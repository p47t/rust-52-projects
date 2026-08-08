import cv2
import numpy as np

net = cv2.dnn.readNet('models/handpose_estimation_mediapipe_2023feb.onnx')

img = cv2.imread('C:\\Users\\p47ts\\.gemini\\antigravity-cli\\brain\\d09151a8-f126-49a8-952f-c914552b155a\\test_hand_1786180118659.jpg')
img = cv2.copyMakeBorder(img, 512, 512, 512, 512, cv2.BORDER_CONSTANT, value=[255, 255, 255])
img = cv2.resize(img, (224, 224))
img = cv2.cvtColor(img, cv2.COLOR_BGR2RGB)
blob = img.astype(np.float32) / 255.0
blob = blob[np.newaxis, :, :, :]

net.setInput(blob)
out_names = net.getUnconnectedOutLayersNames()
out = net.forward(out_names)

print("NHWC Output KP 0-4:", out[0][0][:15])

blob2 = cv2.dnn.blobFromImage(img, 1.0, (224, 224), (0,0,0), False, False)
net.setInput(blob2)
out2 = net.forward(out_names)
print("NCHW Output KP 0-4:", out2[0][0][:15])
