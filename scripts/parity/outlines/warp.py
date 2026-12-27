# Three made-up warps for the outline natives' parity probe: Python moves
# every point in loops, warp.lua hands the same field to outline:warped.
import math

from bubblesub2.scripting import Event, drawing, split_tags, tag_args, text_outline

FRAME = 1000 / 24


def _placed(line, coarse=False):
    tags, text = split_tags(line.text)
    x, y = (float(v) for v in tag_args(tags, "pos"))
    an = int((tag_args(tags, "an") or [line.style_info.alignment])[0])
    style = line.style_info
    outline = text_outline(
        text, style.font_name, style.font_size, scale_x=style.scale_x,
        spacing=style.spacing, align={9: "right"}.get(an, "center"),
        step=3.0 if coarse else 1.5, tolerance=0.4 if coarse else 0.0, keep_specks=not coarse,
    )
    squeeze = (line.play_res[0] / line.play_res[1]) / (4 / 3)
    width = outline.width * squeeze
    left = x - {9: 1}.get(an, 0.5) * width
    top = y - {9: 0}.get(an, 0.5) * outline.height
    return outline, left, top, squeeze


def _frames(line):
    count = math.ceil((line.end - line.start) / FRAME)
    return [(i, round(i * FRAME)) for i in range(count)]


def ripple(line, amp=2.0, wavelength=40.0):
    outline, left, top, squeeze = _placed(line)
    k = 2 * math.pi / wavelength
    for i, t in _frames(line):
        a = amp / (1 + i)
        out = []
        for contour in outline.contours:
            moved = []
            for px, py in contour:
                px *= squeeze
                ax, ay = left + px, top + py
                moved.append((
                    px + a * math.sin(k * ax + 0.5 * k * ay + 0.01 * t),
                    py + a * math.sin(-0.8 * k * ax + 0.02 * t + 2.0),
                ))
            out.append(moved)
        yield Event(
            text=f"{{\\an7\\pos({left:.2f},{top:.2f})\\p1}}{drawing(out)}",
            start=line.start + t,
            end=min(line.start + round((i + 1) * FRAME), line.end),
        )


def _normals(contours):
    def area(c):
        return sum(x0 * y1 - x1 * y0 for (x0, y0), (x1, y1) in zip(c, c[1:] + c[:1]))
    biggest = max(contours, key=lambda c: abs(area(c)), default=None)
    sign = 1 if biggest is None or area(biggest) > 0 else -1
    out = []
    for c in contours:
        n = len(c)
        normals = []
        for i in range(n):
            (xa, ya), (xb, yb) = c[i - 1], c[(i + 1) % n]
            tx, ty = xb - xa, yb - ya
            length = math.hypot(tx, ty) or 1.0
            normals.append((sign * ty / length, -sign * tx / length))
        out.append(normals)
    return out


def swell(line, grow=1.0):
    outline, left, top, squeeze = _placed(line)
    contours = [[(px * squeeze, py) for px, py in c] for c in outline.contours]
    points = [p for c in contours for p in c]
    cx = sum(x for x, _ in points) / len(points)
    cy = sum(y for _, y in points) / len(points)
    normals = _normals(contours)
    for i, t in _frames(line):
        s = 0.02 * i
        d = grow * i
        out = []
        for contour, nc in zip(contours, normals):
            moved = []
            for (px, py), (nx, ny) in zip(contour, nc):
                rx, ry = px - cx, py - cy
                moved.append((
                    px + s * rx + d * nx + 0.5 * math.sin(0.3 * ry + 0.004 * t),
                    py + s * ry - i + d * ny,
                ))
            out.append(moved)
        yield Event(
            text=(
                f"{{\\an7\\pos({left:.2f},{top:.2f})\\p1}}{drawing(out)}"
                f"{{\\p0}}|{drawing([[(x + left, y + top) for x, y in out[0]]])}"
            ),
            start=line.start + t,
            end=min(line.start + round((i + 1) * FRAME), line.end),
        )


def rim(line, grow=-0.6):
    outline, left, top, squeeze = _placed(line, coarse=True)
    contours = [[(px * squeeze, py) for px, py in c] for c in outline.contours]
    xs = [x for c in contours for x, _ in c]
    ys = [y for c in contours for _, y in c]
    cx, cy = (max(xs) + min(xs)) / 2, (max(ys) + min(ys)) / 2
    normals = _normals(contours)
    k, w = 2 * math.pi / 40, 2 * math.pi / 450
    for i, t in _frames(line):
        d = grow * (i + 1)
        out = [
            [
                (
                    px + d * nx + math.sin(k * (0.8 * (px - cx) + 0.6 * (py - cy)) + w * t),
                    py + d * ny
                    + math.sin(k * (0.8 * (py - cy) - 0.6 * (px - cx)) + 1.3 * w * t + 1.0),
                )
                for (px, py), (nx, ny) in zip(c, nc)
            ]
            for c, nc in zip(contours, normals)
        ]
        here = drawing(out)
        head = f"{{\\an7\\pos({left:.2f},{top:.2f})"
        end = min(line.start + round((i + 1) * FRAME), line.end)
        yield Event(text=f"{head}\\p1}}{here}", start=line.start + t, end=end, layer=line.layer)
        clip = drawing([[(x + left, y + top) for x, y in c] for c in out])
        yield Event(
            text=f"{head}\\clip(1,{clip})\\p1}}{here}",
            start=line.start + t,
            end=end,
            layer=line.layer + 1,
        )
