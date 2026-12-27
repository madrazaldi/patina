"""Black-box smoke test of the CLI, storage, conversion and two-part downloads."""
import json
import os
import pathlib
import subprocess
import sys
import tempfile


def main():
    exe = pathlib.Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        env = dict(os.environ, PATINA_MOCK_SPLIT="1", PATINA_DATA_DIR=tmp,
                   XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp, HOME=tmp)

        def run(*args):
            return subprocess.check_output([exe, *args], env=env, text=True, timeout=45)

        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=s=320x180:d=2",
                        root / "movie.mkv"], check=True)
        server = subprocess.Popen([sys.executable, pathlib.Path(__file__).with_name("mock_pms.py"),
                                   "--media", tmp, "--port", "0"], env=env, stderr=subprocess.PIPE, text=True)
        try:
            url = server.stderr.readline().split()[-1]
            token = "sample-private-token"
            run("login", "--url", url, "--token", token)
            report = run("doctor", "--network", "--json")
            assert token not in report and url not in report, report
            assert json.loads(report)["mpvIpc"], report
            assert json.loads(run("unified", "library", "--json"))["results"]["groups"]
            assert run("cached").strip()
            assert json.loads(run("stats", "--json"))["plays"] >= 0
            run("downloads", "add", "100", "--version", "2")
            run("downloads", "add", "101", "--height", "480")
            saved = json.loads(run("downloads", "--json"))
            assert len(saved) == 2
            split = next(d for d in saved if d["bundle"]["parts"] == 2)
            assert split["state"] == "done" and split["bundle"]["subtitles"] == [0, 1], split
            path = split["file"]
            assert pathlib.Path(path + ".patina-media-1").read_bytes() == pathlib.Path(path).read_bytes()
            assert "Offline subtitle" in pathlib.Path(path + ".patina-sub-1").read_text()
            assert all(d["state"] == "done" for d in saved)
            print("Diagnostics, library, history, conversion, split download and subtitles passed.")
        finally:
            server.terminate()
            server.wait(timeout=5)


if __name__ == "__main__":
    main()
