$ErrorActionPreference = "Stop"

$modelsDir = "models"
if (-not (Test-Path $modelsDir)) {
    New-Item -ItemType Directory -Path $modelsDir | Out-Null
    Write-Host "Created models directory."
}

$models = @(
    @{
        url = "https://github.com/opencv/opencv_zoo/raw/master/models/palm_detection_mediapipe/palm_detection_mediapipe_2023feb.onnx"
        file = "$modelsDir\palm_detection_mediapipe_2023feb.onnx"
    },
    @{
        url = "https://github.com/opencv/opencv_zoo/raw/master/models/handpose_estimation_mediapipe/handpose_estimation_mediapipe_2023feb.onnx"
        file = "$modelsDir\handpose_estimation_mediapipe_2023feb.onnx"
    }
)

foreach ($model in $models) {
    if (-not (Test-Path $model.file)) {
        Write-Host "Downloading $($model.file)..."
        Invoke-WebRequest -Uri $model.url -OutFile $model.file
        Write-Host "Successfully downloaded $($model.file)."
    } else {
        Write-Host "$($model.file) already exists. Skipping."
    }
}

Write-Host "All models downloaded successfully!"
