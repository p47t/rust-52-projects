use opencv::{core, dnn, imgcodecs, imgproc, prelude::*};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut net = dnn::read_net_def("models/handpose_estimation_mediapipe_2023feb.onnx")?;
    let out_names = net.get_unconnected_out_layers_names()?;
    for i in 0..out_names.len() {
        println!("Layer {}: {}", i, out_names.get(i)?);
    }
    Ok(())
}
