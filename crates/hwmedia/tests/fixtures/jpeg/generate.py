import io
import os
import pathlib
import subprocess

from PIL import Image

HERE = pathlib.Path(__file__).parent
QUADRANTS = [(200, 30, 40), (20, 180, 60), (30, 40, 220), (128, 128, 128)]
PIL_SAMPLING = {"444": 0, "422": 1, "420": 2}


def quadrants(width, height):
    image = Image.new("RGB", (width, height))
    for i, color in enumerate(QUADRANTS):
        left, top = (i % 2) * width // 2, (i // 2) * height // 2
        image.paste(color, (left, top, width, height))
    return image


def pil(name, image, **options):
    image.save(HERE / name, "JPEG", quality=95, **options)


def cjpeg(name, image, sample):
    raw = io.BytesIO()
    image.save(raw, "PPM")
    command = os.environ.get("CJPEG", "cjpeg").split()
    done = subprocess.run(
        [*command, "-quality", "95", "-sample", sample],
        input=raw.getvalue(),
        capture_output=True,
        check=True,
    )
    (HERE / name).write_bytes(done.stdout)


for label, subsampling in PIL_SAMPLING.items():
    pil(f"q{label}.jpg", quadrants(64, 48), subsampling=subsampling)
pil("q420_odd.jpg", quadrants(70, 38), subsampling=2)
pil("q420_restart.jpg", quadrants(64, 48), subsampling=2, restart_marker_blocks=2)
pil("gray.jpg", quadrants(64, 48).convert("L"))
pil("progressive.jpg", quadrants(64, 48), progressive=True)
cjpeg("q440.jpg", quadrants(64, 48), "1x2,1x1,1x1")
cjpeg("q411.jpg", quadrants(64, 48), "4x1,1x1,1x1")
