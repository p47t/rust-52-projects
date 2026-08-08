use opencv::{core, dnn, imgcodecs, imgproc, prelude::*};
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut net = dnn::read_net("models/handpose_estimation_mediapipe_2023feb.onnx", "", "")?;
    let img = imgcodecs::imread("test_assets/test_hand.jpg", imgcodecs::IMREAD_COLOR)?;
    
    // Evaluate Right Hand (Original Image)
    println!("Testing Right Hand (Original Image)");
    evaluate_handedness(&mut net, &img)?;
    
    // Evaluate Left Hand (Flipped Image)
    let mut left_hand_img = core::Mat::default();
    core::flip(&img, &mut left_hand_img, 1)?;
    println!("\nTesting Left Hand (Horizontally Flipped Image)");
    evaluate_handedness(&mut net, &left_hand_img)?;
    
    Ok(())
}

fn evaluate_handedness(net: &mut dnn::Net, img: &core::Mat) -> Result<(), Box<dyn std::error::Error>> {
    let mut resized = core::Mat::default();
    imgproc::resize(img, &mut resized, core::Size::new(224, 224), 0.0, 0.0, imgproc::INTER_AREA)?;
    
    let mut rgb = core::Mat::default();
    imgproc::cvt_color(&resized, &mut rgb, imgproc::COLOR_BGR2RGB, 0, core::AlgorithmHint::ALGO_HINT_DEFAULT)?;
    
    let mut float_mat = core::Mat::default();
    rgb.convert_to(&mut float_mat, core::CV_32F, 1.0 / 255.0, 0.0)?;
    let blob = float_mat.reshape_nd(1, &[1, 224, 224, 3])?;
    
    net.set_input(&blob, "", 1.0, core::Scalar::default())?;
    let out_names = net.get_unconnected_out_layers_names()?;
    let mut out_layers = core::Vector::<core::Mat>::new();
    net.forward(&mut out_layers, &out_names)?;
    
    let score = *out_layers.get(2)?.at_2d::<f32>(0, 0)?;
    println!("  Unflipped Score: {}", score);
    
    // Evaluate Flipped Crop
    let mut flipped_rgb = core::Mat::default();
    core::flip(&rgb, &mut flipped_rgb, 1)?;
    let mut flipped_float = core::Mat::default();
    flipped_rgb.convert_to(&mut flipped_float, core::CV_32F, 1.0 / 255.0, 0.0)?;
    let blob2 = flipped_float.reshape_nd(1, &[1, 224, 224, 3])?;
    
    net.set_input(&blob2, "", 1.0, core::Scalar::default())?;
    let mut out_layers2 = core::Vector::<core::Mat>::new();
    net.forward(&mut out_layers2, &out_names)?;
    
    let flipped_score = *out_layers2.get(2)?.at_2d::<f32>(0, 0)?;
    println!("  Flipped Score:   {}", flipped_score);
    
    let handedness = if flipped_score > score { "Left Hand" } else { "Right Hand" };
    println!("  -> Detected as:  {}", handedness);
    
    Ok(())
}
