import argparse
import json
import re
import subprocess
from pathlib import Path


def ffmpeg(*args):
    return subprocess.check_output(["ffmpeg", "-hide_banner", "-loglevel", "error", *map(str, args)])


def inspect(path):
    probe = subprocess.check_output(["ffprobe", "-v", "error", "-show_packets", "-of", "json", str(path)])
    packets = json.loads(probe)["packets"]
    video = [float(p["pts_time"]) for p in packets if p["codec_type"] == "video"]
    audio = [float(p["pts_time"]) for p in packets if p["codec_type"] == "audio"]
    canvas = ffmpeg("-i", path, "-an", "-vf", "crop=4:4:150:150,scale=1:1,format=gray",
                    "-fps_mode", "passthrough", "-f", "rawvideo", "-")
    flash = next(pts for pts, level in zip(video, canvas) if level > 245)
    pcm = ffmpeg("-i", path, "-vn", "-ac", "1", "-ar", 48000, "-f", "s16le", "-")
    first = next(i for i, sample in enumerate(memoryview(pcm).cast("h")) if abs(sample) > 2000)
    # Decode a region outside the subtitle into a small thumbnail for the frame with the flash.
    thumb = ffmpeg("-ss", max(0, flash - video[0]), "-i", path, "-an", "-frames:v", 1,
                   "-vf", "crop=2560:960:0:0,scale=160:60,format=gray", "-f", "rawvideo", "-")
    return video, flash, audio[0] + first / 48000, thumb


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("fixture", type=Path)
    parser.add_argument("captures", nargs="+", type=Path)
    args = parser.parse_args()
    _, _, _, source = inspect(args.fixture)
    for capture in args.captures:
        pts, flash, tone, frame = inspect(capture)
        gaps = [b - a for a, b in zip(pts, pts[1:])]
        cue_masks = ffmpeg("-i", capture, "-an", "-vf",
                           "crop=960:100:800:1160,scale=96:10,format=gray",
                           "-fps_mode", "passthrough", "-f", "rawvideo", "-")
        regions = [cue_masks[i:i+960] for i in range(0, len(cue_masks), 960)]
        cover = [t for t, pixels in zip(pts, regions) if sum(p < 25 for p in pixels) > 80]
        short = sum(1 for t in cover if flash+1.35 <= t <= flash+2.35)
        gpu_path = capture.parent / "gpu.csv"
        gpu = []
        if gpu_path.is_file():
            for match in re.finditer(r"(?m)^(\d+),\s*(\d+),\s*(\d+)\s*$", gpu_path.read_text()):
                gpu.append(tuple(map(int, match.groups())))
        print(json.dumps({
            "case": capture.parent.name, "flash_sec": round(flash, 3),
            "tone_minus_flash_ms": round((tone - flash) * 1000, 1),
            "max_frame_gap_ms": round(max(gaps) * 1000, 1),
            "luma_mae_at_flash": round(sum(abs(a-b) for a,b in zip(source,frame)) / len(source), 2),
            "short_cue_covered_frames": short,
            "peak_gpu_mib_percent_nvenc": list(map(max, zip(*gpu))) if gpu else [],
        }))


if __name__ == "__main__":
    main()
