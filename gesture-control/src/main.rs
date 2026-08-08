use anyhow::Result;
use clap::Parser;
use std::thread;

mod controller;
mod vision;
mod anchors;
mod palm;

/// Hand gesture OS controller using OpenCV 5 and Enigo
#[derive(Parser)]
#[command(
    name = "gesture-control",
    version,
    about = "Zero-overhead hand gesture OS controller in Rust"
)]
struct Cli {
    /// Webcam index to capture video from
    #[arg(short, long, default_value_t = 0)]
    camera: i32,

    /// Disable visual preview feedback and HSV sliders
    #[arg(short = 'n', long)]
    no_preview: bool,

}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let show_preview = !cli.no_preview;

    // 1. Create a lightweight cross-thread channel
    let (tx, rx) = std::sync::mpsc::channel();

    println!("Starting Vision Processor thread...");
    // 2. Spawn the vision thread for low-latency video decoding and tracking
    let vision_handle = thread::spawn(move || {
        if let Err(e) = vision::run_vision_loop(cli.camera, tx, show_preview) {
            eprintln!("Error in vision thread: {:?}", e);
        }
    });

    println!("Starting OS Controller main loop...");
    // 3. Run the controller loop (enigo simulation) in the main thread
    controller::run_controller_loop(rx)?;

    // Wait for vision thread to clean up on exit
    if let Err(e) = vision_handle.join() {
        eprintln!("Failed to join vision thread: {:?}", e);
    }

    println!("Shutdown successful.");
    Ok(())
}
