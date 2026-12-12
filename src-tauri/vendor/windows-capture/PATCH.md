# LinguaPlay integration

This is the published Windows Capture 2.0.1 source under its MIT license.
LinguaPlay adds a default handler callback exposing the live Windows capture
session after it starts. This lets the app change the system outline without
restarting capture. It also adds `Frame::buffer_crop_with`, which lets capture
handlers reuse a Direct3D staging texture instead of allocating one for every
cropped frame. The app keeps separate reusable textures for the main OCR sample
and the subtitle tracking patch.
