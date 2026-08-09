use anyhow::{bail, Result};
use opencv::{
    core::{Mat, Point, Rect, Scalar, Size, CV_32F},
    dnn, highgui, imgproc,
    prelude::*,
    videoio,
};
use std::sync::mpsc::Sender;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GestureState {
    Hover { x: f32, y: f32 },
    Click { x: f32, y: f32 },
    Scroll { dy: f32 },
    WaveLeft,
    WaveRight,
    Idle,
}


pub struct MediaPipeHandPose {
    pub keypoints: Vec<Point>,
    pub score: f32,
    pub is_left_hand: bool,
}

/// Detects 21 3D Hand Landmarks on a cropped Hand ROI using OpenCV Zoo MediaPipe ONNX Neural Model
pub fn detect_mediapipe_handpose(
    net: &mut dnn::Net,
    frame: &Mat,
    palm: &crate::palm::PalmDetection,
) -> Result<Option<MediaPipeHandPose>> {
    let wrist = palm.landmarks[0];
    let middle = palm.landmarks[2];

    let dx = wrist.x - middle.x;
    let dy = wrist.y - middle.y;
    let dist = (dx * dx + dy * dy).sqrt();
    let half_width = dist * 1.56;
    let half_height = half_width;
    let width = half_width * 2.0;
    let height = half_height * 2.0;

    let palm_center = opencv::core::Point2f::new(
        wrist.x + (middle.x - wrist.x) / 2.0,
        wrist.y + (middle.y - wrist.y) / 2.0,
    );

    let pt0 = opencv::core::Point2f::new(palm_center.x - half_width, palm_center.y - half_height);
    let pt1 = opencv::core::Point2f::new(palm_center.x + half_width, palm_center.y + half_height);

    // Create rotation matrix manually
    let angle_rad = (palm.angle as f64) * std::f64::consts::PI / 180.0;
    let alpha = angle_rad.cos();
    let beta = angle_rad.sin();
    
    let mut rotation_matrix = Mat::new_rows_cols_with_default(2, 3, opencv::core::CV_64F, Scalar::all(0.0))?;
    *rotation_matrix.at_2d_mut::<f64>(0, 0)? = alpha;
    *rotation_matrix.at_2d_mut::<f64>(0, 1)? = beta;
    *rotation_matrix.at_2d_mut::<f64>(0, 2)? = (1.0 - alpha) * palm_center.x as f64 - beta * palm_center.y as f64;
    *rotation_matrix.at_2d_mut::<f64>(1, 0)? = -beta;
    *rotation_matrix.at_2d_mut::<f64>(1, 1)? = alpha;
    *rotation_matrix.at_2d_mut::<f64>(1, 2)? = beta * palm_center.x as f64 + (1.0 - alpha) * palm_center.y as f64;

    // Inverse rotation matrix
    let tx = *rotation_matrix.at_2d::<f64>(0, 2)?;
    let ty = *rotation_matrix.at_2d::<f64>(1, 2)?;
    let mut inverse_rotation_matrix = Mat::new_rows_cols_with_default(2, 3, opencv::core::CV_64F, Scalar::all(0.0))?;
    *inverse_rotation_matrix.at_2d_mut::<f64>(0, 0)? = alpha;
    *inverse_rotation_matrix.at_2d_mut::<f64>(0, 1)? = -beta;
    *inverse_rotation_matrix.at_2d_mut::<f64>(0, 2)? = -alpha * tx + beta * ty;
    *inverse_rotation_matrix.at_2d_mut::<f64>(1, 0)? = beta;
    *inverse_rotation_matrix.at_2d_mut::<f64>(1, 1)? = alpha;
    *inverse_rotation_matrix.at_2d_mut::<f64>(1, 2)? = -beta * tx - alpha * ty;

    let mut rotated_image = Mat::default();
    imgproc::warp_affine_def(
        frame,
        &mut rotated_image,
        &rotation_matrix,
        Size::new(frame.cols(), frame.rows()),
    )?;

    let x0 = pt0.x.max(0.0) as i32;
    let y0 = pt0.y.max(0.0) as i32;
    let x1 = (pt1.x.min(frame.cols() as f32)) as i32;
    let y1 = (pt1.y.min(frame.rows() as f32)) as i32;

    let roi_rect = Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0));
    if roi_rect.width <= 0 || roi_rect.height <= 0 {
        return Ok(None);
    }

    let crop = Mat::roi(&rotated_image, roi_rect)?;

    let pad_left = (-pt0.x).max(0.0) as i32;
    let pad_top = (-pt0.y).max(0.0) as i32;
    let pad_right = (pt1.x - frame.cols() as f32).max(0.0) as i32;
    let pad_bottom = (pt1.y - frame.rows() as f32).max(0.0) as i32;

    let mut padded_crop = Mat::default();
    opencv::core::copy_make_border(
        &crop,
        &mut padded_crop,
        pad_top,
        pad_bottom,
        pad_left,
        pad_right,
        opencv::core::BORDER_CONSTANT,
        Scalar::default(),
    )?;

    let mut resized = Mat::default();
    imgproc::resize(
        &padded_crop,
        &mut resized,
        Size::new(224, 224),
        0.0,
        0.0,
        imgproc::INTER_AREA,
    )?;

    let mut rgb = Mat::default();
    imgproc::cvt_color_def(&resized, &mut rgb, imgproc::COLOR_BGR2RGB)?;

    // Double-inference handedness detection (MediaPipe is heavily right-hand biased)
    // We evaluate both the unflipped and flipped crop. The model will ALWAYS return a higher
    // Right-Handedness score (Layer 2) for whichever image looks more like a true Right Hand.
    
    let mut evaluate = |img: &Mat| -> Result<(f32, f32, opencv::core::Vector<Mat>)> {
        let mut float_mat = Mat::default();
        img.convert_to(&mut float_mat, CV_32F, 1.0 / 255.0, 0.0)?;
        let blob = float_mat.reshape_nd(1, &[1, 224, 224, 3])?;
        net.set_input(&blob, "", 1.0, Scalar::default())?;
        
        let mut out_layers = opencv::core::Vector::<Mat>::new();
        let out_names = net.get_unconnected_out_layers_names()?;
        net.forward(&mut out_layers, &out_names)?;
        
        let mut score = 1.0f32;
        let mut handedness = 1.0f32;
        if out_layers.len() > 2 {
            score = *out_layers.get(1)?.at_2d::<f32>(0, 0)?;
            handedness = *out_layers.get(2)?.at_2d::<f32>(0, 0)?;
        }
        Ok((score, handedness, out_layers))
    };

    let (score_unflipped, handedness_unflipped, out_unflipped) = evaluate(&rgb)?;
    
    let mut rgb_flipped = Mat::default();
    opencv::core::flip(&rgb, &mut rgb_flipped, 1)?;
    let (score_flipped, handedness_flipped, out_flipped) = evaluate(&rgb_flipped)?;

    // If the flipped image scores higher as a Right Hand than the unflipped image,
    // the original image MUST be a Left Hand.
    let is_left_hand = handedness_flipped > handedness_unflipped;
    
    // Use the outputs that correspond to the "Right Hand" interpretation for maximum accuracy,
    // as the model fits right hands much better than left hands.
    let (best_out, score) = if is_left_hand {
        (out_flipped, score_flipped)
    } else {
        (out_unflipped, score_unflipped)
    };
    
    let out_mat = best_out.get(0)?;
    
    let inv_m00 = *inverse_rotation_matrix.at_2d::<f64>(0, 0)?;
    let inv_m01 = *inverse_rotation_matrix.at_2d::<f64>(0, 1)?;
    let inv_m02 = *inverse_rotation_matrix.at_2d::<f64>(0, 2)?;
    let inv_m10 = *inverse_rotation_matrix.at_2d::<f64>(1, 0)?;
    let inv_m11 = *inverse_rotation_matrix.at_2d::<f64>(1, 1)?;
    let inv_m12 = *inverse_rotation_matrix.at_2d::<f64>(1, 2)?;

    let mut keypoints = Vec::with_capacity(21);
    for i in 0..21 {
        let mut x_val = *out_mat.at_2d::<f32>(0, (i * 3) as i32)?;
        let y_val = *out_mat.at_2d::<f32>(0, (i * 3 + 1) as i32)?;
        
        // If we used the flipped output, we must mirror the X coordinates back to the original crop
        if is_left_hand {
            x_val = 224.0 - x_val;
        }

        let px_crop = (x_val / 224.0) * width;
        let py_crop = (y_val / 224.0) * height;

        let px_rot = px_crop + pt0.x;
        let py_rot = py_crop + pt0.y;

        let px_orig = inv_m00 * (px_rot as f64) + inv_m01 * (py_rot as f64) + inv_m02;
        let py_orig = inv_m10 * (px_rot as f64) + inv_m11 * (py_rot as f64) + inv_m12;

        keypoints.push(Point::new(
            (px_orig as i32).clamp(0, frame.cols() - 1),
            (py_orig as i32).clamp(0, frame.rows() - 1),
        ));
    }

    Ok(Some(MediaPipeHandPose { keypoints, score, is_left_hand }))
}

pub fn run_vision_loop(
    camera_id: i32,
    tx: Sender<GestureState>,
    show_preview: bool,
) -> Result<()> {
    // 1. Open webcam
    let mut cap = videoio::VideoCapture::new(camera_id, videoio::CAP_ANY)?;
    if !cap.is_opened()? {
        bail!("Failed to open camera with ID {}", camera_id);
    }

    // Set resolution to 640x480 for fast processing
    cap.set(videoio::CAP_PROP_FRAME_WIDTH, 640.0)?;
    cap.set(videoio::CAP_PROP_FRAME_HEIGHT, 480.0)?;

    // Initialize MediaPipe 21 Hand Landmark ONNX Neural Network Model
    let mut handpose_net = dnn::read_net_def("models/handpose_estimation_mediapipe_2023feb.onnx")
        .map_err(|_| anyhow::anyhow!("Failed to load models/handpose_estimation_mediapipe_2023feb.onnx. Please ensure the models/ directory exists and contains the required ONNX files."))?;
    let mut palm_net = dnn::read_net_def("models/palm_detection_mediapipe_2023feb.onnx")
        .map_err(|_| anyhow::anyhow!("Failed to load models/palm_detection_mediapipe_2023feb.onnx. Please ensure the models/ directory exists and contains the required ONNX files."))?;
    
    let _ = handpose_net.set_preferable_backend(dnn::DNN_BACKEND_OPENCV);
    let _ = handpose_net.set_preferable_target(dnn::DNN_TARGET_CPU);
    println!("MediaPipe 21 Hand Landmark ONNX model loaded successfully.");
    
    let _ = palm_net.set_preferable_backend(dnn::DNN_BACKEND_OPENCV);
    let _ = palm_net.set_preferable_target(dnn::DNN_TARGET_CPU);
    println!("MediaPipe Palm Detection ONNX model loaded successfully.");

    let window_name = "Gesture Control - Feed (Press ESC to exit)";
    let settings_window = "Settings";

    let mut palm_conf_int = 65;
    let mut pose_conf_int = 75;
    let mut debounce_frames_int = 10;

    if show_preview {
        highgui::named_window(window_name, highgui::WINDOW_AUTOSIZE)?;
        highgui::named_window(settings_window, highgui::WINDOW_AUTOSIZE)?;

        highgui::create_trackbar(
            "Palm Conf %",
            settings_window,
            Some(&mut palm_conf_int),
            100,
            None,
        )?;
        highgui::create_trackbar(
            "Pose Conf %",
            settings_window,
            Some(&mut pose_conf_int),
            100,
            None,
        )?;
        highgui::create_trackbar(
            "Debounce Frames",
            settings_window,
            Some(&mut debounce_frames_int),
            30,
            None,
        )?;
    }

    let mut frame = Mat::default();

    // Wave gesture detection history
    let mut last_palm_x = 0.0f32;
    let mut last_wave_time = Instant::now();
    let mut velocity_x_smoothed = 0.0f32;
    let mut last_frame_time = Instant::now();
    let mut hand_was_present = false;

    let mut last_scroll_y = 0.0f32;
    let mut scroll_initialized = false;

    // Gesture Debouncing History
    let mut finger_history: std::collections::VecDeque<usize> = std::collections::VecDeque::with_capacity(10);

    // Temporal tracking state
    #[derive(Clone)]
    struct TrackedHand {
        keypoints: Vec<Point>,
        score: f32,
        center: Point,
        left_votes: i32,
        is_left_hand: bool,
        missed_frames: usize,
    }
    let mut hand_trackers: Vec<TrackedHand> = Vec::new();

    println!("Starting vision processing loop...");

    loop {
        cap.read(&mut frame)?;
        if frame.empty() {
            continue;
        }

        let mut current_state = GestureState::Idle;

        let current_time = Instant::now();
        let dt = current_time.duration_since(last_frame_time).as_secs_f32().max(0.001);
        last_frame_time = current_time;
        
        let (palm_conf_threshold, pose_conf_threshold, debounce_frames) = if show_preview {
            let p_conf = highgui::get_trackbar_pos("Palm Conf %", settings_window).unwrap_or(palm_conf_int);
            let h_conf = highgui::get_trackbar_pos("Pose Conf %", settings_window).unwrap_or(pose_conf_int);
            let d_frames = highgui::get_trackbar_pos("Debounce Frames", settings_window).unwrap_or(debounce_frames_int);
            (p_conf as f32 / 100.0, h_conf as f32 / 100.0, d_frames as usize)
        } else {
            (0.65, 0.75, 10)
        };

        let mut raw_kps = Vec::new();

        if let Ok(palms) = crate::palm::detect_mediapipe_palm(&mut palm_net, &frame, palm_conf_threshold) {
            for palm in palms {
                if let Ok(Some(pose)) = detect_mediapipe_handpose(&mut handpose_net, &frame, &palm) {
                    if pose.keypoints.len() == 21 && pose.score > pose_conf_threshold {
                        raw_kps.push((pose.keypoints, pose.score, pose.is_left_hand));
                    }
                }
            }
        }
        
        // Temporal Tracking: Match raw detections to history using greedy distance assignment
        let mut new_trackers: Vec<TrackedHand> = Vec::new();
        let mut matched_raw = vec![false; raw_kps.len()];
        let mut matched_tracker = vec![false; hand_trackers.len()];
        
        // Build all possible pairs of (tracker_idx, raw_idx, distance)
        let mut pairs = Vec::new();
        for (t_idx, tracker) in hand_trackers.iter().enumerate() {
            for (r_idx, (kps, _score, _is_left)) in raw_kps.iter().enumerate() {
                let dx = (kps[0].x - tracker.center.x) as f32;
                let dy = (kps[0].y - tracker.center.y) as f32;
                let dist = (dx*dx + dy*dy).sqrt();
                pairs.push((t_idx, r_idx, dist));
            }
        }
        
        // Sort pairs by distance (closest first)
        pairs.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap());
        
        // Assign greedily
        for (t_idx, r_idx, dist) in pairs {
            if dist > 400.0 { continue; } // Maximum tracking distance
            if !matched_tracker[t_idx] && !matched_raw[r_idx] {
                matched_tracker[t_idx] = true;
                matched_raw[r_idx] = true;
                
                let mut tracker = hand_trackers[t_idx].clone();
                let (kps, score, is_left) = &raw_kps[r_idx];
                
                tracker.keypoints = kps.clone();
                tracker.score = *score;
                tracker.center = kps[0];
                tracker.missed_frames = 0;
                
                // Voting system: heavily smooth handedness. 
                if *is_left {
                    tracker.left_votes = (tracker.left_votes + 1).min(30);
                } else {
                    tracker.left_votes = (tracker.left_votes - 1).max(-30);
                }
                
                // Hysteresis: only flip the actual handedness state if there's overwhelming conviction.
                if tracker.left_votes >= 20 {
                    tracker.is_left_hand = true;
                } else if tracker.left_votes <= -20 {
                    tracker.is_left_hand = false;
                }
                new_trackers.push(tracker);
            }
        }
        
        // Handle unmatched trackers (missed frames)
        for (t_idx, tracker) in hand_trackers.iter_mut().enumerate() {
            if !matched_tracker[t_idx] {
                tracker.missed_frames += 1;
                if tracker.missed_frames < 5 {
                    new_trackers.push(tracker.clone());
                }
            }
        }
        
        // Create new trackers for unmatched raw detections
        for (i, (kps, score, is_left)) in raw_kps.iter().enumerate() {
            if !matched_raw[i] {
                new_trackers.push(TrackedHand {
                    keypoints: kps.clone(),
                    score: *score,
                    center: kps[0],
                    left_votes: if *is_left { 2 } else { -2 },
                    is_left_hand: *is_left,
                    missed_frames: 0,
                });
            }
        }
        
        hand_trackers = new_trackers;
        
        // Build all_kps from active trackers
        let mut all_kps = Vec::new();
        for tracker in &hand_trackers {
            all_kps.push((tracker.keypoints.clone(), tracker.score, tracker.is_left_hand));
        }

        // Sort hands by score descending so the most confident hand is primary
        all_kps.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        
        // Ensure at most one Left Hand and one Right Hand exist, picking the highest confidence one
        let mut filtered_kps = Vec::new();
        let mut has_left = false;
        let mut has_right = false;
        for kp in all_kps {
            if kp.2 && !has_left {
                has_left = true;
                filtered_kps.push(kp);
            } else if !kp.2 && !has_right {
                has_right = true;
                filtered_kps.push(kp);
            }
        }
        let mut all_kps = filtered_kps;

        // Mirror frame horizontally for intuitive interaction
        let mut flipped = Mat::default();
        opencv::core::flip(&frame, &mut flipped, 1)?;
        frame = flipped;
        let cols = frame.cols();

        // Mirror keypoints to match flipped frame for all detected hands
        for (hand_kps, _, _) in &mut all_kps {
            for kp in hand_kps {
                kp.x = cols - kp.x;
            }
        }

        // Process only the primary (first) hand for GestureState to maintain cursor stability
        if let Some((primary_kps, _, _)) = all_kps.first() {
            let kps = primary_kps; // Alias for primary hand logic
            let dist = |p1: Point, p2: Point| -> f32 {
                let dx = (p1.x - p2.x) as f32;
                let dy = (p1.y - p2.y) as f32;
                (dx * dx + dy * dy).sqrt()
            };

            // A finger is considered extended if its tip is further from the wrist than its PIP joint.
            // This relies purely on relative geometric distance and works in 360 degrees of rotation.
            let wrist = kps[0];
            let index_ext = dist(wrist, kps[8]) > dist(wrist, kps[6]);
            let middle_ext = dist(wrist, kps[12]) > dist(wrist, kps[10]);
            let ring_ext = dist(wrist, kps[16]) > dist(wrist, kps[14]);
            let pinky_ext = dist(wrist, kps[20]) > dist(wrist, kps[18]);

            let extended_count = (index_ext as usize)
                + (middle_ext as usize)
                + (ring_ext as usize)
                + (pinky_ext as usize);

            // Gesture Debouncing: Low-pass filter using mode of last N frames
            if debounce_frames == 0 {
                finger_history.clear();
            } else {
                while finger_history.len() >= debounce_frames {
                    finger_history.pop_front();
                }
                finger_history.push_back(extended_count);
            }

            let debounced_count = if debounce_frames == 0 {
                extended_count
            } else {
                let mut counts = [0; 5];
                for &c in &finger_history {
                    if c <= 4 {
                        counts[c] += 1;
                    }
                }
                counts.iter().enumerate()
                    .max_by_key(|&(_, &val)| val)
                    .map(|(idx, _)| idx)
                    .unwrap_or(extended_count)
            };

            let track_x_min = 160.0f32;
            let track_x_max = 480.0f32;
            let track_y_min = 120.0f32;
            let track_y_max = 360.0f32;

            let map_coords = |pt: Point| -> (f32, f32) {
                let nx = ((pt.x as f32) - track_x_min) / (track_x_max - track_x_min);
                let ny = ((pt.y as f32) - track_y_min) / (track_y_max - track_y_min);
                (nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0))
            };

            let palm_pt = kps[0];
            let elapsed_wave = current_time.duration_since(last_wave_time).as_secs_f32();
            
            if !hand_was_present {
                last_palm_x = palm_pt.x as f32;
                velocity_x_smoothed = 0.0;
            }
            
            let dx = (palm_pt.x as f32) - last_palm_x;
            last_palm_x = palm_pt.x as f32;
            
            let velocity = dx / dt;
            let alpha_vel = (dt * 10.0).clamp(0.0, 1.0);
            velocity_x_smoothed = alpha_vel * velocity + (1.0 - alpha_vel) * velocity_x_smoothed;

            let mut waved = false;
            if debounced_count >= 4 && elapsed_wave > 1.2 {
                if velocity_x_smoothed < -450.0 {
                    current_state = GestureState::WaveLeft;
                    last_wave_time = current_time;
                    waved = true;
                } else if velocity_x_smoothed > 450.0 {
                    current_state = GestureState::WaveRight;
                    last_wave_time = current_time;
                    waved = true;
                }
            }

            hand_was_present = true;

            if !waved {
                match debounced_count {
                    0 => {
                        let coord = map_coords(kps[5]);
                        current_state = GestureState::Click { x: coord.0, y: coord.1 };
                        scroll_initialized = false;
                    }
                    1 => {
                        let coord = map_coords(kps[8]);
                        current_state = GestureState::Hover { x: coord.0, y: coord.1 };
                        scroll_initialized = false;
                    }
                    2 => {
                        let avg_y = (kps[8].y as f32 + kps[12].y as f32) / 2.0;
                        if !scroll_initialized {
                            last_scroll_y = avg_y;
                            scroll_initialized = true;
                            current_state = GestureState::Scroll { dy: 0.0 };
                        } else {
                            let dy = (avg_y - last_scroll_y) / 10.0;
                            current_state = GestureState::Scroll { dy };
                            last_scroll_y = avg_y;
                        }
                    }
                    _ => {
                        let coord = map_coords(kps[0]);
                        current_state = GestureState::Hover { x: coord.0, y: coord.1 };
                        scroll_initialized = false;
                    }
                }
            }
        } else {
            hand_was_present = false;
            velocity_x_smoothed = 0.0;
        }

        // Draw all detected hands
        if show_preview {
            let mut left_count = 0;
            let mut right_count = 0;
            for (_hand_idx, (hand_kps, pose_score, is_left_hand)) in all_kps.iter().enumerate() {
                let connections = [
                    (0, 1), (1, 2), (2, 3), (3, 4),      // Thumb
                    (0, 5), (5, 6), (6, 7), (7, 8),      // Index
                    (5, 9), (9, 10), (10, 11), (11, 12), // Middle
                    (9, 13), (13, 14), (14, 15), (15, 16),// Ring
                    (13, 17), (17, 18), (18, 19), (19, 20),// Pinky
                    (0, 17),
                ];
                
                // Fixed colors: Magenta for Left Hand, Cyan for Right Hand
                let color = if *is_left_hand { Scalar::new(255.0, 0.0, 255.0, 0.0) } else { Scalar::new(255.0, 255.0, 0.0, 0.0) };
                let label_name = if *is_left_hand {
                    left_count += 1;
                    if left_count > 1 { format!("Left Hand {}", left_count) } else { "Left Hand".to_string() }
                } else {
                    right_count += 1;
                    if right_count > 1 { format!("Right Hand {}", right_count) } else { "Right Hand".to_string() }
                };
                
                for &(start, end) in &connections {
                    let _ = imgproc::line(&mut frame, hand_kps[start], hand_kps[end], color, 2, 8, 0);
                }
                for kp in hand_kps {
                    let _ = imgproc::circle(&mut frame, *kp, 5, Scalar::new(0.0, 255.0, 255.0, 0.0), -1, 8, 0);
                }
                let y_offset = 80 + ((left_count + right_count - 1) as i32 * 30);
                let _ = imgproc::put_text(
                    &mut frame,
                    &format!("{} Score: {:.2}", label_name, pose_score),
                    Point::new(20, y_offset),
                    imgproc::FONT_HERSHEY_SIMPLEX,
                    0.6,
                    color,
                    1,
                    8,
                    false,
                );
            }
        }

        // Draw tracking region boundary
        if show_preview {
            let track_x_min = 160.0f32;
            let track_x_max = 480.0f32;
            let track_y_min = 120.0f32;
            let track_y_max = 360.0f32;
            
            let _ = imgproc::rectangle(
                &mut frame,
                Rect::new(
                    track_x_min as i32,
                    track_y_min as i32,
                    (track_x_max - track_x_min) as i32,
                    (track_y_max - track_y_min) as i32,
                ),
                Scalar::new(255.0, 255.0, 255.0, 0.0),
                1,
                8,
                0,
            );
        }

        if matches!(current_state, GestureState::Idle) {
            scroll_initialized = false;
        }

        // Transmit State to Controller Thread
        tx.send(current_state)?;

        // Draw HUD overlay in preview window
        if show_preview {
            let label = match current_state {
                GestureState::Hover { x, y } => format!("Hover: {:.2}, {:.2}", x, y),
                GestureState::Click { x, y } => format!("Click / Drag: {:.2}, {:.2}", x, y),
                GestureState::Scroll { dy } => format!("Scroll: dy={:.2}", dy),
                GestureState::WaveLeft => "Wave Left (Switch Desktop)".to_string(),
                GestureState::WaveRight => "Wave Right (Switch Desktop)".to_string(),
                GestureState::Idle => "Searching for hand...".to_string(),
            };

            // Display HUD on frame
            let _ = imgproc::put_text(
                &mut frame,
                &label,
                Point::new(20, 40),
                imgproc::FONT_HERSHEY_SIMPLEX,
                0.8,
                Scalar::new(0.0, 255.0, 0.0, 0.0),
                2,
                8,
                false,
            );

            // Render camera feed
            highgui::imshow(window_name, &frame)?;

            let key = highgui::wait_key(10)?;
            if key == 27 {
                // ESC key pressed
                break;
            }
        }
    }

    if show_preview {
        highgui::destroy_all_windows()?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;



    #[test]
    fn test_mediapipe_palm_detection() {
        let model = "models/palm_detection_mediapipe_2023feb.onnx";
        if !std::path::Path::new(model).exists() {
            println!("Skipping test: {} not found", model);
            return;
        }
        let mut net = dnn::read_net_def(model).unwrap();
        let frame = opencv::imgcodecs::imread("test_assets/hand.jpg", opencv::imgcodecs::IMREAD_COLOR).unwrap();
        if let Some(palm) = crate::palm::detect_mediapipe_palm(&mut net, &frame, 0.65).unwrap_or_default().first() {
            println!("Palm detected at x={}, y={}, score={}, angle={}", palm.center.x, palm.center.y, palm.score, palm.angle);
            assert!(palm.score > 0.5);
        } else {
            panic!("Palm not detected in real test image!");
        }
    }

    #[test]
    fn test_load_mediapipe_onnx_models() {
        let palm_path = "models/palm_detection_mediapipe_2023feb.onnx";
        let hand_path = "models/handpose_estimation_mediapipe_2023feb.onnx";
        if !std::path::Path::new(palm_path).exists() || !std::path::Path::new(hand_path).exists() {
            println!("Skipping test: MediaPipe ONNX models not found");
            return;
        }
        let palm_net = dnn::read_net_def(palm_path);
        if let Err(ref e) = palm_net {
            println!("palm_net error: {:?}", e);
        }
        let handpose_net = dnn::read_net_def(hand_path);
        if let Err(ref e) = handpose_net {
            println!("handpose_net error: {:?}", e);
        }
        assert!(palm_net.is_ok(), "Failed to load palm_detection_mediapipe_2023feb.onnx: {:?}", palm_net.err());
        assert!(handpose_net.is_ok(), "Failed to load handpose_estimation_mediapipe_2023feb.onnx: {:?}", handpose_net.err());
    }

    #[test]
    fn test_mediapipe_handpose_tensor_output() {
        if let Ok(mut net) = dnn::read_net_def("models/handpose_estimation_mediapipe_2023feb.onnx") {
            let dummy = Mat::new_rows_cols_with_default(224, 224, opencv::core::CV_8UC3, Scalar::all(128.0)).unwrap();
            let mut float_mat = Mat::default();
            dummy.convert_to(&mut float_mat, CV_32F, 1.0 / 255.0, 0.0).unwrap();
            let blob = float_mat.reshape_nd(1, &[1, 224, 224, 3]).unwrap();
            net.set_input(&blob, "", 1.0, Scalar::default()).unwrap();
            let mut out_layers = opencv::core::Vector::<Mat>::new();
            let out_names = net.get_unconnected_out_layers_names().unwrap();
            net.forward(&mut out_layers, &out_names).unwrap();
            if !out_layers.is_empty() {
                for i in 0..out_layers.len() {
                    let m = out_layers.get(i).unwrap();
                    println!("Layer {}: rows {}, cols {}, dims {:?}", i, m.rows(), m.cols(), m.size().unwrap());
                }
                let out_mat = out_layers.get(0).unwrap();
                for i in 0..5 {
                    let x = *out_mat.at_2d::<f32>(0, (i * 3) as i32).unwrap();
                    let y = *out_mat.at_2d::<f32>(0, (i * 3 + 1) as i32).unwrap();
                    let z = *out_mat.at_2d::<f32>(0, (i * 3 + 2) as i32).unwrap();
                    println!("Keypoint {}: x={:.4}, y={:.4}, z={:.4}", i, x, y, z);
                }
            }
        }
    }

    #[test]
    fn test_handpose_drawing_on_image() {
        let hand_path = "models/handpose_estimation_mediapipe_2023feb.onnx";
        let palm_path = "models/palm_detection_mediapipe_2023feb.onnx";
        if !std::path::Path::new(hand_path).exists() || !std::path::Path::new(palm_path).exists() {
            println!("Skipping test: MediaPipe ONNX models not found");
            return;
        }
        let mut net = dnn::read_net_def(hand_path).unwrap();
        let mut palm_net = dnn::read_net_def(palm_path).unwrap();

        // 1. Read real test image
        let original_img = opencv::imgcodecs::imread("test_assets/hand.jpg", opencv::imgcodecs::IMREAD_COLOR).unwrap();
        let mut img = Mat::default();
        opencv::core::copy_make_border(&original_img, &mut img, 512, 512, 512, 512, opencv::core::BORDER_CONSTANT, Scalar::all(255.0)).unwrap();

        // 2. Run Palm Detection
        let palms = crate::palm::detect_mediapipe_palm(&mut palm_net, &img, 0.65).unwrap();
        let palm = palms.first().expect("Palm not detected");

        // 3. Run Handpose Detection
        let result = detect_mediapipe_handpose(&mut net, &img, &palm).unwrap();

        assert!(result.is_some());
        let pose = result.unwrap();
        println!("Detected 21 keypoints with score {}", pose.score);

        // Assert orientation bug does not exist (landmark 8/fingertip lies inside the hand's expanded image region)
        let tip = pose.keypoints[8];
        let bx = palm.bbox.x;
        let by = palm.bbox.y;
        let bw = palm.bbox.width;
        let bh = palm.bbox.height;
        
        let is_inside_expanded_box = tip.x >= bx - bw && tip.x <= bx + 2 * bw && tip.y >= by - 2 * bh && tip.y <= by + 2 * bh;
        assert!(is_inside_expanded_box, "Orientation Bug Caught! Fingertip x={} y={} is wildly out of bounds of palm x={} y={} w={} h={}", tip.x, tip.y, bx, by, bw, bh);

        // 4. Draw keypoints
        for p in pose.keypoints.iter() {
            imgproc::circle(&mut img, *p, 5, Scalar::new(0.0, 255.0, 255.0, 0.0), -1, imgproc::LINE_8, 0).unwrap();
        }

        let out_path = std::env::temp_dir().join("test_result.jpg");
        opencv::imgcodecs::imwrite(out_path.to_str().unwrap(), &img, &opencv::core::Vector::new()).unwrap();
        println!("test_result.jpg written successfully to {:?}", out_path);
    }

    #[test]
    fn test_far_blank_image() {
        // Test False Acceptance Rate (FAR): A blank (solid black) image should yield NO palm.
        let model = "models/palm_detection_mediapipe_2023feb.onnx";
        if !std::path::Path::new(model).exists() {
            println!("Skipping test: {} not found", model);
            return;
        }
        let mut net = dnn::read_net_def(model).unwrap();
        let frame = Mat::new_rows_cols_with_default(480, 640, opencv::core::CV_8UC3, Scalar::all(0.0)).unwrap();
        let result = crate::palm::detect_mediapipe_palm(&mut net, &frame, 0.65).unwrap();
        assert!(result.is_empty(), "FAR Failure: Palm detected in solid black image!");
    }

    #[test]
    fn test_far_noise_image() {
        // Test False Acceptance Rate (FAR): Random static noise should yield NO palm.
        let model = "models/palm_detection_mediapipe_2023feb.onnx";
        if !std::path::Path::new(model).exists() {
            println!("Skipping test: {} not found", model);
            return;
        }
        let mut net = dnn::read_net_def(model).unwrap();
        let mut frame = Mat::new_rows_cols_with_default(480, 640, opencv::core::CV_8UC3, Scalar::all(0.0)).unwrap();
        opencv::core::randu(&mut frame, &Scalar::all(0.0), &Scalar::all(255.0)).unwrap();
        let result = crate::palm::detect_mediapipe_palm(&mut net, &frame, 0.65).unwrap();
        assert!(result.is_empty(), "FAR Failure: Palm detected in random noise image!");
    }

    #[test]
    fn test_far_geometric_shapes() {
        // Test False Acceptance Rate (FAR): Random geometric shapes (mocking background objects or faces) should yield NO palm.
        let model = "models/palm_detection_mediapipe_2023feb.onnx";
        if !std::path::Path::new(model).exists() {
            println!("Skipping test: {} not found", model);
            return;
        }
        let mut net = dnn::read_net_def(model).unwrap();
        let mut frame = Mat::new_rows_cols_with_default(480, 640, opencv::core::CV_8UC3, Scalar::all(255.0)).unwrap();
        
        // Draw some random skin-colored blobs and shapes that are NOT hands
        imgproc::circle(&mut frame, Point::new(320, 240), 100, Scalar::new(140.0, 180.0, 220.0, 0.0), -1, imgproc::LINE_8, 0).unwrap();
        imgproc::rectangle(&mut frame, Rect::new(100, 100, 150, 200), Scalar::new(120.0, 150.0, 200.0, 0.0), -1, imgproc::LINE_8, 0).unwrap();
        imgproc::circle(&mut frame, Point::new(500, 100), 50, Scalar::new(50.0, 50.0, 200.0, 0.0), -1, imgproc::LINE_8, 0).unwrap();
        
        let result = crate::palm::detect_mediapipe_palm(&mut net, &frame, 0.65).unwrap();
        assert!(result.is_empty(), "FAR Failure: Palm detected in geometric shapes image!");
    }

    #[test]
    fn test_handedness_scores() -> Result<()> {
        let model = "models/handpose_estimation_mediapipe_2023feb.onnx";
        if !std::path::Path::new(model).exists() {
            println!("Skipping test: {} not found", model);
            return Ok(());
        }
        let mut net = dnn::read_net_def(model)?;
        
        let out_names = net.get_unconnected_out_layers_names()?;
        for i in 0..out_names.len() {
            println!("Layer {}: {}", i, out_names.get(i)?);
        }
        
        let img = opencv::imgcodecs::imread("test_assets/hand.jpg", opencv::imgcodecs::IMREAD_COLOR)?;
        
        let evaluate = |net: &mut dnn::Net, img: &Mat| -> Result<(f32, f32)> {
            let mut resized = Mat::default();
            imgproc::resize(img, &mut resized, Size::new(224, 224), 0.0, 0.0, imgproc::INTER_AREA)?;
            let mut rgb = Mat::default();
            imgproc::cvt_color_def(&resized, &mut rgb, imgproc::COLOR_BGR2RGB)?;
            
            let mut float_mat = Mat::default();
            rgb.convert_to(&mut float_mat, CV_32F, 1.0 / 255.0, 0.0)?;
            let blob = float_mat.reshape_nd(1, &[1, 224, 224, 3])?;
            net.set_input(&blob, "", 1.0, Scalar::default())?;
            let mut out_layers = opencv::core::Vector::<Mat>::new();
            let out_names = net.get_unconnected_out_layers_names()?;
            net.forward(&mut out_layers, &out_names)?;
            
            let keypoints = out_layers.get(0)?;
            let thumb_x = *keypoints.at_2d::<f32>(0, 4 * 3)?; // Thumb tip x
            let pinky_x = *keypoints.at_2d::<f32>(0, 20 * 3)?; // Pinky tip x
            
            let wrist_x = *keypoints.at_2d::<f32>(0, 0 * 3)?;
            let wrist_y = *keypoints.at_2d::<f32>(0, 0 * 3 + 1)?;
            let index_x = *keypoints.at_2d::<f32>(0, 5 * 3)?;
            let index_y = *keypoints.at_2d::<f32>(0, 5 * 3 + 1)?;
            let pinkymcp_x = *keypoints.at_2d::<f32>(0, 17 * 3)?;
            let pinkymcp_y = *keypoints.at_2d::<f32>(0, 17 * 3 + 1)?;
            
            let dx1 = index_x - wrist_x;
            let dy1 = index_y - wrist_y;
            let dx2 = pinkymcp_x - wrist_x;
            let dy2 = pinkymcp_y - wrist_y;
            let cross = dx1 * dy2 - dy1 * dx2;
            
            println!("    Thumb X: {:.1}, Pinky X: {:.1}, Cross: {:.1}", thumb_x, pinky_x, cross);
            
            let layer1 = *out_layers.get(1)?.at_2d::<f32>(0, 0)?;
            let layer2 = *out_layers.get(2)?.at_2d::<f32>(0, 0)?;
            
            let mut flipped_rgb = Mat::default();
            opencv::core::flip(&rgb, &mut flipped_rgb, 1)?;
            let mut flipped_float = Mat::default();
            flipped_rgb.convert_to(&mut flipped_float, CV_32F, 1.0 / 255.0, 0.0)?;
            let blob2 = flipped_float.reshape_nd(1, &[1, 224, 224, 3])?;
            net.set_input(&blob2, "", 1.0, Scalar::default())?;
            let mut out_layers2 = opencv::core::Vector::<Mat>::new();
            net.forward(&mut out_layers2, &out_names)?;
            let flipped_layer1 = *out_layers2.get(1)?.at_2d::<f32>(0, 0)?;
            let flipped_layer2 = *out_layers2.get(2)?.at_2d::<f32>(0, 0)?;
            
            println!("  Unflipped -> L1: {:.3}, L2: {:.3}", layer1, layer2);
            println!("  Flipped   -> L1: {:.3}, L2: {:.3}", flipped_layer1, flipped_layer2);
            Ok((layer2, flipped_layer2))
        };
        
        println!("Right Hand Image:");
        evaluate(&mut net, &img)?;
        
        println!("Left Hand Image:");
        let mut left_hand_img = Mat::default();
        opencv::core::flip(&img, &mut left_hand_img, 1)?;
        evaluate(&mut net, &left_hand_img)?;
        
        Ok(())
    }
    
    #[test]
    fn test_video_one_hand_flipping() -> Result<()> {
        use opencv::videoio::{VideoCapture, CAP_ANY};
        use opencv::core::Point;
        let video_path = "test_assets/one-hand-flipping.mp4";
        let hand_path = "models/handpose_estimation_mediapipe_2023feb.onnx";
        let palm_path = "models/palm_detection_mediapipe_2023feb.onnx";
        if !std::path::Path::new(video_path).exists()
            || !std::path::Path::new(hand_path).exists()
            || !std::path::Path::new(palm_path).exists()
        {
            println!("Skipping test: video or MediaPipe ONNX models not found");
            return Ok(());
        }
        let mut cap = VideoCapture::from_file(video_path, CAP_ANY)?;
        assert!(cap.is_opened()?, "Failed to open one-hand-flipping.mp4");
        
        let mut handpose_net = dnn::read_net_def(hand_path)?;
        let mut palm_net = dnn::read_net_def(palm_path)?;
        
        // Tracking state
        #[derive(Clone)]
        struct TrackedHand {
            keypoints: Vec<Point>,
            score: f32,
            center: Point,
            left_votes: i32,
            is_left_hand: bool,
            missed_frames: usize,
        }
        let mut hand_trackers: Vec<TrackedHand> = Vec::new();

        let mut frame = Mat::default();
        let mut frame_count = 0;
        let mut max_trackers = 0;

        loop {
            cap.read(&mut frame)?;
            if frame.empty() { break; }
            frame_count += 1;

            let mut raw_kps = Vec::new();
            if let Ok(palms) = crate::palm::detect_mediapipe_palm(&mut palm_net, &frame, 0.65) {
                for palm in palms {
                    if let Ok(Some(pose)) = super::detect_mediapipe_handpose(&mut handpose_net, &frame, &palm) {
                        if pose.keypoints.len() == 21 && pose.score > 0.75 {
                            raw_kps.push((pose.keypoints, pose.score, pose.is_left_hand));
                        }
                    }
                }
            }

            let mut new_trackers: Vec<TrackedHand> = Vec::new();
            let mut matched_raw = vec![false; raw_kps.len()];
            let mut matched_tracker = vec![false; hand_trackers.len()];
            
            let mut pairs = Vec::new();
            for (t_idx, tracker) in hand_trackers.iter().enumerate() {
                for (r_idx, (kps, _score, _is_left)) in raw_kps.iter().enumerate() {
                    let dx = (kps[0].x - tracker.center.x) as f32;
                    let dy = (kps[0].y - tracker.center.y) as f32;
                    let dist = (dx*dx + dy*dy).sqrt();
                    pairs.push((t_idx, r_idx, dist));
                }
            }
            
            pairs.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap());
            
            for (t_idx, r_idx, dist) in pairs {
                if dist > 400.0 { continue; }
                if !matched_tracker[t_idx] && !matched_raw[r_idx] {
                    matched_tracker[t_idx] = true;
                    matched_raw[r_idx] = true;
                    
                    let mut tracker = hand_trackers[t_idx].clone();
                    let (kps, score, is_left) = &raw_kps[r_idx];
                    
                    tracker.keypoints = kps.clone();
                    tracker.score = *score;
                    tracker.center = kps[0];
                    tracker.missed_frames = 0;
                    
                    if *is_left {
                        tracker.left_votes = (tracker.left_votes + 1).min(30);
                    } else {
                        tracker.left_votes = (tracker.left_votes - 1).max(-30);
                    }
                    
                    if tracker.left_votes >= 20 {
                        tracker.is_left_hand = true;
                    } else if tracker.left_votes <= -20 {
                        tracker.is_left_hand = false;
                    }
                    new_trackers.push(tracker);
                }
            }
            
            for (t_idx, tracker) in hand_trackers.iter_mut().enumerate() {
                if !matched_tracker[t_idx] {
                    tracker.missed_frames += 1;
                    if tracker.missed_frames < 5 {
                        new_trackers.push(tracker.clone());
                    }
                }
            }
            
            for (i, (kps, score, is_left)) in raw_kps.iter().enumerate() {
                if !matched_raw[i] {
                    new_trackers.push(TrackedHand {
                        keypoints: kps.clone(),
                        score: *score,
                        center: kps[0],
                        left_votes: if *is_left { 2 } else { -2 },
                        is_left_hand: *is_left,
                        missed_frames: 0,
                    });
                }
            }
            
            hand_trackers = new_trackers;
            max_trackers = max_trackers.max(hand_trackers.len());
            
            // Print the state
            if !hand_trackers.is_empty() {
                let mut state_str = format!("Frame {}: ", frame_count);
                for t in &hand_trackers {
                    state_str.push_str(&format!("[{} (votes: {}, missed: {})] ", if t.is_left_hand { "L" } else { "R" }, t.left_votes, t.missed_frames));
                }
                println!("{}", state_str);
            }
        }
        
        println!("Max simultaneous trackers: {}", max_trackers);
        // We assert that the system never spawned a second conflicting tracker at the same time!
        // The user says there is only one physical hand in the video.
        assert!(max_trackers <= 1, "Failed: Tracking system spawned multiple trackers for a single hand!");
        Ok(())
    }
}
