"""Pure-Pillow image helpers: downscale, JPEG encode and change gating."""

from __future__ import annotations

import io

from PIL import Image, ImageChops, ImageStat

from ..types import Frame

THUMB = (96, 60)
# The part of the screen that may differ between two frames that are alike().
ALIKE_AREA = 0.002


def fit_size(width: int, height: int, max_edge: int) -> tuple[int, int]:
    """Size with the long edge capped at max_edge, aspect kept, never upscaled."""
    long_edge = max(width, height)
    if long_edge <= max_edge:
        return width, height
    s = max_edge / long_edge
    return max(1, round(width * s)), max(1, round(height * s))


def downscale(img: Image.Image, max_edge: int) -> Image.Image:
    size = fit_size(img.width, img.height, max_edge)
    if size == img.size:
        return img
    return img.resize(size, Image.Resampling.BILINEAR)


def encode_jpeg(img: Image.Image, quality: int = 70) -> bytes:
    if img.mode != "RGB":
        img = img.convert("RGB")
    buf = io.BytesIO()
    img.save(buf, format="JPEG", quality=quality, optimize=False)
    return buf.getvalue()


def thumbnail(img: Image.Image) -> Image.Image:
    return img.convert("L").resize(THUMB, Image.Resampling.BILINEAR)


def diff_score(a: Image.Image | None, b: Image.Image) -> float:
    """Mean absolute difference of two gray thumbnails, 0..255. None -> 255."""
    if a is None:
        return 255.0
    return float(ImageStat.Stat(ImageChops.difference(a, b)).mean[0])


def alike(a: Frame, b: Frame) -> bool:
    """True when two frames show the same screen but for details such as a
    caret, a clock or a title bar that changed color."""
    if a.jpeg == b.jpeg:
        return True
    if (a.width, a.height) != (b.width, b.height) or a.meta.get("windows") != b.meta.get("windows"):
        return False
    small = []
    try:
        for f in (a, b):
            img = Image.open(io.BytesIO(f.jpeg), formats=["JPEG"])
            img.draft("L", (f.width // 2, f.height // 2))  # decodes a half-size picture, fast
            small.append(img.convert("L"))
    except OSError:
        return False
    changed = ImageChops.difference(*small).point([0] * 40 + [1] * 216)
    return ImageStat.Stat(changed).sum[0] <= ALIKE_AREA * changed.width * changed.height


class ChangeGate:
    """Keep a frame when it differs enough from the last kept frame, or when
    `heartbeat_s` has passed so the model never works from a stale view."""

    def __init__(self, threshold: float = 1.5, heartbeat_s: float = 2.0):
        self.threshold = threshold
        self.heartbeat_s = heartbeat_s
        self.last_thumb: Image.Image | None = None
        self.last_kept_t: float | None = None

    def check(self, img: Image.Image, t: float) -> tuple[bool, bool, float]:
        """Return (keep, changed, score)."""
        th = thumbnail(img)
        score = diff_score(self.last_thumb, th)
        changed = score >= self.threshold
        heartbeat = self.last_kept_t is None or (t - self.last_kept_t) >= self.heartbeat_s
        keep = changed or heartbeat
        if keep:
            self.last_thumb = th
            self.last_kept_t = t
        return keep, changed, score
