#!/usr/bin/env python3
"""Visual regression test of the desktop app.

Starts two mock servers and target/debug/patina in a virtual X display, opens a set of pages, and
compares each with its reference in crates/desktop/tests/screens/: the picture scaled down to
48x30 cells of 16 greys, one hex digit per cell, so a reference is a text file that diffs. Small
differences between machines (fonts, antialiasing) stay under the tolerance; a missing panel, a
broken layout or a blank page does not.

    cargo build -p patina-desktop
    python3 tools/visual.py [--update] [--out DIR]   # DIR gets the full-size PNGs

Needs Xvfb, ffmpeg and a Vulkan driver (Mesa's lavapipe is enough). Linux only.
"""
import argparse, os, pathlib, shutil, subprocess, sys, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parent.parent
REFERENCES = ROOT / "crates/desktop/tests/screens"
SIZE, CELLS = (1440, 900), (48, 30)
PAGES = {
    "home": "/", "library": "/library/1", "item": "/item/100", "show": "/item/500", "settings": "/settings",
    "everywhere": "/screen/everywhere", "servers": "/screen/servers", "storage": "/screen/storage",
}
# Mean difference per cell, and the share of cells that may be far off, in sixteenths of white.
MEAN, FAR, FAR_SHARE = 0.75, 4, 0.05


def grab(display, png):
    """Save the screen as `png` and return its cells."""
    x11 = ["ffmpeg", "-v", "error", "-y", "-f", "x11grab", "-draw_mouse", "0", "-video_size", "%dx%d" % SIZE, "-i", display, "-frames:v", "1"]
    subprocess.run(x11 + [str(png)], check=True)
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", str(png), "-vf", "scale=%d:%d:flags=area,format=gray" % CELLS,
                          "-f", "rawvideo", "-"], check=True, capture_output=True).stdout
    # The square root gives the dark greys this app is made of most of the sixteen steps.
    return [int((v / 255) ** 0.5 * 15.99) for v in raw]


def text(cells):
    w = CELLS[0]
    return "\n".join("".join("%x" % v for v in cells[i:i + w]) for i in range(0, len(cells), w)) + "\n"


def compare(cells, reference):
    want = [int(c, 16) for c in reference.replace("\n", "")]
    if len(want) != len(cells):
        return "the reference has another size"
    off = [abs(a - b) for a, b in zip(cells, want)]
    mean, far = sum(off) / len(off), sum(o >= FAR for o in off) / len(off)
    return f"mean {mean:.2f} of {MEAN}, {far:.1%} far off of {FAR_SHARE:.0%}" if mean > MEAN or far > FAR_SHARE else None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--update", action="store_true", help="write the references")
    ap.add_argument("--out", type=pathlib.Path, default=ROOT / "target/visual")
    ap.add_argument("--display", default=":88")
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    REFERENCES.mkdir(parents=True, exist_ok=True)
    work = pathlib.Path(tempfile.mkdtemp())
    (work / "config/patina").mkdir(parents=True)
    (work / "config/patina/config.toml").write_text(
        '[auth]\ntoken = "x"\naccount_id = "mock-account-uuid"\n[server]\nid = "machine-alpha"\n'
        '[app]\nsetup_done = true\ncheck_updates = false\n')
    (work / "media").mkdir()
    (work / "media/movie.mkv").write_bytes(bytes(4096))
    env = dict(os.environ, DISPLAY=args.display, XDG_CONFIG_HOME=str(work / "config"), XDG_DATA_HOME=str(work / "data"),
               XDG_CACHE_HOME=str(work / "cache"), PATINA_SECRETS="file", PATINA_PLEX_TV_URL="http://127.0.0.1:32525")
    env.pop("WAYLAND_DISPLAY", None)
    running = [subprocess.Popen(["Xvfb", args.display, "-screen", "0", "%dx%dx24" % SIZE], stderr=subprocess.DEVNULL)]
    servers = "32525:Alpha:machine-alpha,32526:Beta:machine-beta"
    for port, name, seed in (("32525", "Alpha", "0"), ("32526", "Beta", "1")):
        running.append(subprocess.Popen(
            [sys.executable, str(ROOT / "tools/mock_pms.py"), "--media", str(work / "media"), "--port", port, "--name", name,
             "--machine", "machine-" + name.lower(), "--seed", seed, "--servers", servers],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
    bad = []
    try:
        time.sleep(2)
        for name, route in PAGES.items():
            app = subprocess.Popen([str(ROOT / "target/debug/patina")], env=dict(env, PATINA_ROUTE=route),
                                   stdout=subprocess.DEVNULL, stderr=(args.out / f"{name}.log").open("w"))
            running.append(app)
            png, cells, last = args.out / f"{name}.png", None, None
            # Wait until the page is there and holds still.
            for _ in range(40):
                time.sleep(0.5)
                last, cells = cells, grab(args.display, png)
                if cells == last and len(set(cells)) > 4:
                    break
            app.terminate()
            app.wait(10)
            file = REFERENCES / f"{name}.txt"
            if args.update:
                file.write_text(text(cells))
                print(f"{name}: written")
                continue
            why = compare(cells, file.read_text()) if file.exists() else "there is no reference"
            print(f"{name}: {why or 'ok'}")
            if why:
                bad.append(name)
                (args.out / f"{name}.txt").write_text(text(cells))
    finally:
        for p in reversed(running):
            p.terminate()
        for p in running:
            p.wait(10)
        shutil.rmtree(work)
    if bad:
        sys.exit(f"Changed: {', '.join(bad)}. See {args.out}; if this is meant, run with --update.")


if __name__ == "__main__":
    main()
