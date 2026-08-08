use opencv::{
    core::{self, Mat, Point2f, Rect, Scalar, Size, Vector, CV_32F},
    dnn, imgproc,
    prelude::*,
};
use anyhow::Result;
use crate::anchors::PALM_ANCHORS;

#[allow(dead_code)]
pub struct PalmDetection {
    pub bbox: Rect,
    pub landmarks: Vec<Point2f>,
    pub score: f32,
    pub angle: f32, // rotation angle in degrees
    pub center: Point2f,
}

pub fn detect_mediapipe_palm(
    net: &mut dnn::Net,
    frame: &Mat,
    conf_threshold: f32,
) -> Result<Vec<PalmDetection>> {
    let input_size = 192;
    let h = frame.rows();
    let w = frame.cols();
    
    // Preprocess: keep aspect ratio, pad to 192x192
    let ratio = (input_size as f32 / h as f32).min(input_size as f32 / w as f32);
    let ratio_h = (h as f32 * ratio) as i32;
    let ratio_w = (w as f32 * ratio) as i32;
    
    let mut resized = Mat::default();
    imgproc::resize(frame, &mut resized, Size::new(ratio_w, ratio_h), 0.0, 0.0, imgproc::INTER_AREA)?;
    
    let pad_h = input_size - ratio_h;
    let pad_w = input_size - ratio_w;
    let pad_left = pad_w / 2;
    let pad_top = pad_h / 2;
    let pad_right = pad_w - pad_left;
    let pad_bottom = pad_h - pad_top;
    
    let mut padded = Mat::default();
    core::copy_make_border(&resized, &mut padded, pad_top, pad_bottom, pad_left, pad_right, core::BORDER_CONSTANT, Scalar::default())?;
    
    let mut rgb = Mat::default();
    imgproc::cvt_color(&padded, &mut rgb, imgproc::COLOR_BGR2RGB, 0, core::AlgorithmHint::ALGO_HINT_DEFAULT)?;
    
    let mut float_mat = Mat::default();
    rgb.convert_to(&mut float_mat, CV_32F, 1.0 / 255.0, 0.0)?;
    
    // NHWC blob
    let blob = float_mat.reshape_nd(1, &[1, 192, 192, 3])?;
    
    net.set_input(&blob, "", 1.0, Scalar::default())?;
    let mut out_layers = Vector::<Mat>::new();
    let out_names = net.get_unconnected_out_layers_names()?;
    net.forward(&mut out_layers, &out_names)?;
    
    if out_layers.len() < 2 {
        return Ok(Vec::new());
    }
    
    let regressors = out_layers.get(0)?; // [1, 2016, 18]
    let classificators = out_layers.get(1)?; // [1, 2016, 1]
    
    let scale = w.max(h) as f32;
    
    let mut boxes = Vector::<Rect>::new();
    let mut scores = Vector::<f32>::new();
    let mut all_landmarks = Vec::new();
    
    for i in 0..2016 {
        let score_val = *classificators.at_nd::<f32>(&[0, i, 0])?;
        // sigmoid
        let score = 1.0 / (1.0 + (-score_val).exp());
        
        if score > conf_threshold {
            let cx_delta = *regressors.at_nd::<f32>(&[0, i, 0])? / 192.0;
            let cy_delta = *regressors.at_nd::<f32>(&[0, i, 1])? / 192.0;
            let w_delta = *regressors.at_nd::<f32>(&[0, i, 2])? / 192.0;
            let h_delta = *regressors.at_nd::<f32>(&[0, i, 3])? / 192.0;
            
            let anchor_x = PALM_ANCHORS[i as usize][0];
            let anchor_y = PALM_ANCHORS[i as usize][1];
            
            let cx = cx_delta + anchor_x;
            let cy = cy_delta + anchor_y;
            
            let x1 = (cx - w_delta / 2.0) * scale - (pad_left as f32 / ratio);
            let y1 = (cy - h_delta / 2.0) * scale - (pad_top as f32 / ratio);
            let w_box = (w_delta) * scale;
            let h_box = (h_delta) * scale;
            
            boxes.push(Rect::new(x1 as i32, y1 as i32, w_box as i32, h_box as i32));
            scores.push(score);
            
            let mut lms = Vec::with_capacity(7);
            for j in 0..7 {
                let lx_delta = *regressors.at_nd::<f32>(&[0, i, 4 + j * 2])? / 192.0;
                let ly_delta = *regressors.at_nd::<f32>(&[0, i, 4 + j * 2 + 1])? / 192.0;
                
                let lx = (lx_delta + anchor_x) * scale - (pad_left as f32 / ratio);
                let ly = (ly_delta + anchor_y) * scale - (pad_top as f32 / ratio);
                lms.push(Point2f::new(lx, ly));
            }
            all_landmarks.push(lms);
        }
    }
    
    if boxes.is_empty() {
        return Ok(Vec::new());
    }
    
    let mut indices = Vector::<i32>::new();
    dnn::nms_boxes(&boxes, &scores, 0.5, 0.1, &mut indices, 1.0, 0)?;
    
    if indices.is_empty() {
        return Ok(Vec::new());
    }
    
    let mut raw_detections: Vec<PalmDetection> = Vec::new();
    for idx in indices {
        let best_idx = idx as usize;
        let best_box = boxes.get(best_idx)?;
        let best_score = scores.get(best_idx)?;
        let best_lms = &all_landmarks[best_idx];
        
        let wrist = best_lms[0];
        let middle = best_lms[2];
        let dy = middle.y - wrist.y;
        let dx = middle.x - wrist.x;
        let angle_rad = dy.atan2(dx);
        let angle_deg = angle_rad.to_degrees() + 90.0;
        
        let palm_center = Point2f::new(
            best_box.x as f32 + best_box.width as f32 / 2.0,
            best_box.y as f32 + best_box.height as f32 / 2.0,
        );
        
        raw_detections.push(PalmDetection {
            bbox: best_box,
            landmarks: best_lms.clone(),
            score: best_score,
            angle: angle_deg,
            center: palm_center,
        });
    }
    
    // Distance-based suppression (IoU often fails for vastly different sized boxes on the same hand)
    let mut detections: Vec<PalmDetection> = Vec::new();
    for det in raw_detections {
        let mut duplicate = false;
        for existing in &detections {
            let dx = existing.center.x - det.center.x;
            let dy = existing.center.y - det.center.y;
            let dist = (dx * dx + dy * dy).sqrt();
            let min_size = existing.bbox.width.min(existing.bbox.height) as f32;
            if dist < min_size * 0.75 { // If centers are closer than 75% of the box size, it's the same hand
                duplicate = true;
                break;
            }
        }
        if !duplicate {
            detections.push(det);
        }
    }
    
    Ok(detections)
}
