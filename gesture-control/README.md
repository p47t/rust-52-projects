# Native OS Gesture Controller in Rust

A zero-overhead, low-latency hand gesture OS controller written in Rust. It utilizes OpenCV 5's DNN module and MediaPipe ONNX models for high-speed AI hand tracking. Input coordinates and detected gestures are sent via a lock-free thread channel (`std::sync::mpsc`) to a controller loop running `enigo` to simulate native mouse movement, clicks, dragging, scrolling, and virtual desktop switching.

## Features

- **Robust AI Tracking**: Powered by MediaPipe's Palm Detection and Hand Pose Estimation ONNX models for highly accurate 21-point 3D hand tracking.
- **Multi-Hand Support & Auto Left-Hand Fallback**: Detects and tracks multiple hands simultaneously. Bypasses the model's inherent right-hand bias by automatically generating a virtual right-hand crop for left hands.
- **Pinch to Click/Drag**: Detects 0 fingers extended (a fist or pinch gesture) to trigger a mouse down event, allowing you to click, double-click, and drag windows or select text.
- **Hover / Move**: Detects 1 finger extended (e.g. index finger) to move the mouse cursor smoothly.
- **Scroll up/down**: Detects 2 fingers extended and maps vertical hand movement to high-resolution scrolling.
- **Wave to Switch Virtual Desktops**: Detects a fast wave gesture (with 4+ fingers extended) left or right to switch virtual desktops (sends Win + Ctrl + Left/Right).
- **Mode-Based Debouncing**: Robust low-pass filtering on finger extension states to reject false positives and momentary tracking glitches.

## Thread Architecture & Zero-Overhead Concurrency

To ensure ultra-low latency and zero input-lag, the project splits responsibilities across two dedicated OS threads:

```mermaid
graph TD
    A[Webcam Video Capture] -->|BGR Frame| B[OpenCV 5 DNN Vision Loop Thread]
    B -->|MediaPipe Palm Detection| C[Hand Crop Extraction]
    C -->|MediaPipe Handpose Estimation| D[Gesture Classification & Debouncing Engine]
    D -->|GestureState Enum| E(std::sync::mpsc Channel)
    E -->|GestureState| F[Main Controller Thread]
    F -->|Enigo Input Simulation| G[Windows / OS Input APIs]
```

1. **Vision Processing Thread**: 
   - Decodes video frames at a target resolution of 640x480.
   - Runs MediaPipe Palm Detection to find hands.
   - Runs MediaPipe 3D Hand Pose Estimation to extract 21 landmarks.
   - Automatically handles right-hand model bias with sub-millisecond flipped re-inference.
   - Classifies gestures and sends a lightweight `GestureState` enum through a `std::sync::mpsc::channel`.
2. **OS Input Controller Thread (Main Thread)**:
   - Blocks on receiving `GestureState` updates.
   - Applies Exponential Moving Average (EMA) smoothing to mouse coordinates to eliminate cursor jitter.
   - Executes OS-specific input events using native Win32 input injection (or X11/Wayland).

## Smooth Coordinate Tracking

Mouse movements are smoothed using an Exponential Moving Average (EMA):
$$\text{Position}_{\text{smoothed}} = \alpha \cdot \text{Position}_{\text{new}} + (1 - \alpha) \cdot \text{Position}_{\text{last}}$$
The smoothing factor $\alpha$ is set to `0.20`, balancing responsiveness and noise reduction.

## Setup and Models

Before running the application, you must download the MediaPipe ONNX models. A PowerShell script is provided to do this automatically:

```powershell
.\download_models.ps1
```

This will download `palm_detection_mediapipe_2023feb.onnx` and `handpose_estimation_mediapipe_2023feb.onnx` from the OpenCV Zoo into the `models/` directory.

## Calibration & Tuning

The application provides a live OpenCV window for calibrating the neural network thresholds to match your environment.

```bash
cargo run
```

### Tuning Trackbars:
1. **Palm Conf %**: Minimum confidence required for the palm detector to register a hand. Default is 65%. Increase if you see false positives (like faces being tracked).
2. **Pose Conf %**: Minimum confidence required for the 3D landmark regressor. Default is 75%. Increase for stricter tracking.
3. **Debounce Frames**: The number of frames used for the mode-based low-pass filter. Default is 10. Increase for higher stability, decrease for lower latency.

## Running Headless

Once your parameters are tuned, you can run the controller headlessly without visual overlays or trackbar windows for absolute zero-overhead execution:

```bash
cargo run --release -- --no-preview
```

## Build Requirements

- OpenCV 5.x installation.
- `libclang` on your system PATH for bindings generation.
- Windows development headers.
