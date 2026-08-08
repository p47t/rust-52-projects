use opencv::{core, dnn, imgcodecs, imgproc, prelude::*};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut net = dnn::read_net_def("models/handpose_estimation_mediapipe_2023feb.onnx")?;
    let img = imgcodecs::imread("test_assets/hand.jpg", imgcodecs::IMREAD_COLOR)?;
    
    let mut resized = core::Mat::default();
    imgproc::resize(&img, &mut resized, core::Size::new(224, 224), 0.0, 0.0, imgproc::INTER_AREA)?;
    
    let mut rgb = core::Mat::default();
    imgproc::cvt_color(&resized, &mut rgb, imgproc::COLOR_BGR2RGB, 0, core::AlgorithmHint::ALGO_HINT_DEFAULT)?;
    
    let mut float_mat = core::Mat::default();
    rgb.convert_to(&mut float_mat, core::CV_32F, 1.0 / 255.0, 0.0)?;
    let blob = float_mat.reshape_nd(1, &[1, 224, 224, 3])?;
    
    net.set_input(&blob, "", 1.0, core::Scalar::default())?;
    let out_names = net.get_unconnected_out_layers_names()?;
    let mut out_layers = core::Vector::<core::Mat>::new();
    net.forward(&mut out_layers, &out_names)?;
    
    let keypoints = out_layers.get(0)?;
    
    let wrist_x = *keypoints.at_2d::<f32>(0, 0 * 3)?;
    let wrist_y = *keypoints.at_2d::<f32>(0, 0 * 3 + 1)?;
    
    let index_x = *keypoints.at_2d::<f32>(0, 5 * 3)?;
    let index_y = *keypoints.at_2d::<f32>(0, 5 * 3 + 1)?;
    
    let pinky_x = *keypoints.at_2d::<f32>(0, 17 * 3)?;
    let pinky_y = *keypoints.at_2d::<f32>(0, 17 * 3 + 1)?;
    
    let dx1 = index_x - wrist_x;
    let dy1 = index_y - wrist_y;
    let dx2 = pinky_x - wrist_x;
    let dy2 = pinky_y - wrist_y;
    
    let cross = dx1 * dy2 - dy1 * dx2;
    
    println!("dx1: {}, dy1: {}, dx2: {}, dy2: {}, cross: {}", dx1, dy1, dx2, dy2, cross);
    
    Ok(())
}
