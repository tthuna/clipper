"""Builds banner-white-animated.svg from the paths of banner-white.svg.

    python animate_banner.py <banner-white.svg> <output.svg>
"""
import re
import sys

T = 6.4  # loop length, seconds
TOP, BOTTOM = 32, 224  # height of the mark
INK, PAPER, LIME = "#050505", "#ffffff", "#c8f23a"

OUT = ".7 0 .15 1"    # fast travel, soft landing
SOFT = ".3 0 .3 1"
HOLD = "0 0 1 1"

# One block = (left, right, left radius, right radius)
MARK = [(16, 40, 12, 12), (60, 98, 12, 12), (118, 240, 12, 56)]
PRESS = [(28, 52, 12, 12), (64, 102, 12, 12), (114, 226, 12, 56)]
OVER = [(16, 288, 12, 0), (282, 646, 0, 0), (640, 1026, 0, 56)]  # overlaps hide the seams
CLIP = [(16, 288, 12, 0), (282, 646, 0, 0), (640, 1010, 0, 56)]
CUT = [(16, 275, 12, 12), (295, 633, 12, 12), (653, 1010, 12, 56)]
SQUASH = [(16, 37, 10.5, 10.5), (54, 90, 12, 12), (107, 229, 12, 56)]

HEAD = (1.66, 2.80)  # playhead start and end
X0, X1 = 16, 1002


def crossing(x):
    return HEAD[0] + (x - X0) / (X1 - X0) * (HEAD[1] - HEAD[0])


def block(l, r, a, b):
    t, d = TOP, BOTTOM
    return (f"M{l} {t+a}A{a} {a} 0 0 1 {l+a} {t}L{r-b} {t}A{b} {b} 0 0 1 {r} {t+b}"
            f"L{r} {d-b}A{b} {b} 0 0 1 {r-b} {d}L{l+a} {d}A{a} {a} 0 0 1 {l} {d-a}Z")


def track(attr, keys):
    """keys: (time, value, easing used to reach it)."""
    if keys[-1][0] < T:
        keys = [*keys, (T, keys[-1][1], HOLD)]
    times = [k[0] for k in keys]
    assert times[0] == 0 and times == sorted(times), times
    return (f'<animate attributeName="{attr}" dur="{T}s" repeatCount="indefinite" calcMode="spline" '
            f'keyTimes="{";".join(f"{t/T:.5g}" for t in times)}" '
            f'keySplines="{";".join(k[2] for k in keys[1:])}" '
            f'values="{";".join(str(k[1]) for k in keys)}"/>')


def piece(i):
    open_at = 1.08 + (2 - i) * .04   # the right block leads
    fold_at = 2.92 + i * .07         # the left block leads
    keys = [(0, MARK[i], HOLD), (.90, MARK[i], HOLD), (open_at, PRESS[i], SOFT),
            (open_at + .38, OVER[i], OUT), (1.64, CLIP[i], SOFT)]
    # Edges facing a cut open as the playhead passes it.
    now = list(CLIP[i])
    for x, side in ((285, 0), (643, 1)):
        if i not in (side, side + 1):
            continue
        t = crossing(x)
        keys.append((t, tuple(now), HOLD))
        for k in ((1, 3) if i == side else (0, 2)):
            now[k] = CUT[i][k]
        keys.append((t + .16, tuple(now), ".2 .8 .3 1"))
    keys += [(fold_at, CUT[i], HOLD), (fold_at + .46, SQUASH[i], OUT), (fold_at + .74, MARK[i], SOFT)]
    return f'<path d="{block(*MARK[i])}">{track("d", [(t, block(*v), e) for t, v, e in keys])}</path>'


def build(source):
    place = re.search(r'<g transform="([^"]+)"', source)[1]
    word = re.search(r'<path fill="none"[^>]* d="([^"]+)"', source)[1]
    dot = re.search(r'<rect (x="[^"]+" y="[^"]+" width="26" height="26" rx="4")', source)[1]
    mark = re.search(r'<path fill="#050505" d="[^"]+"/>', source)[0]
    blocks = "".join(piece(i) for i in range(3))
    stroke = 'fill="none" stroke-width="26" stroke-linejoin="miter"'
    blink = "".join((
        f'<animate attributeName="opacity" dur="{T}s" repeatCount="indefinite" calcMode="discrete" ',
        f'keyTimes="{";".join(f"{t/T:.5g}" for t in (0, 1.95, 2.2, 2.55, 2.75))}" values="1;.2;1;.2;1"/>'))
    head = track("x", [(0, X0 - 12, HOLD), (HEAD[0], X0 - 12, HOLD), (HEAD[1], X1, HOLD), (HEAD[1] + .14, 1012, HOLD)])
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1600 500" width="1600" height="500" role="img"><title>Clipper</title>
<style>.still{{display:none}}@media (prefers-reduced-motion:reduce){{.still{{display:inline}}.moving{{display:none}}}}</style>
<defs><clipPath id="clip">{blocks}</clipPath></defs>
<rect width="1600" height="500" fill="{PAPER}"/>
<g transform="{place}">
<path {stroke} stroke="{INK}" d="{word}"/><rect {dot} fill="{INK}"/>
<g class="still">{mark}</g>
<g class="moving"><g fill="{INK}">{blocks}</g>
<g clip-path="url(#clip)"><path {stroke} stroke="{PAPER}" d="{word}"/><rect {dot} fill="{LIME}">{blink}</rect>
<rect x="{X0-12}" y="{TOP}" width="8" height="{BOTTOM-TOP}" fill="{LIME}" opacity="0">{head}<animate attributeName="opacity" dur="{T}s" repeatCount="indefinite" calcMode="discrete" keyTimes="0;{HEAD[0]/T:.5g};{(HEAD[1]+.14)/T:.5g}" values="0;1;0"/></rect></g></g>
</g></svg>
'''


if __name__ == "__main__":
    src, out = sys.argv[1:3]
    with open(src, encoding="utf-8") as f:
        svg = build(f.read())
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        f.write(svg)
