"""Run with python3 tests/desktop.py target/debug/navify on Linux."""

import json
import os
import subprocess as sp
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

root = Path(__file__).resolve().parents[1]
art = (root / "assets/icons/hicolor/32x32/apps/navify.png").read_bytes()
requests = []
reject = threading.Event()
refresh = threading.Event()
favorites = [dict(id=f"fav{i}", title=f"Favorite {i}", duration=60, starred="2025-01-01")
             for i in range(3)]


class Library(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        url = urlsplit(self.path)
        method = url.path.split("/")[-1]
        q = {k: v[0] for k, v in parse_qs(url.query).items()}
        key = q.get("id", q.get("query", q.get("artist")))
        requests.append((method, key))
        data = {"status": "ok"}
        if method == "getAlbumList2":
            start, size = int(q["offset"]), int(q["size"])
            shelf = size == 12 and not start
            tag = q["type"] if shelf else "grid"
            end = 12 if shelf else min(31, start + min(7, size))
            data["albumList2"] = {"album": [
                {"id": f"{tag}{i}", "name": f"Album {i}"} for i in range(start, end)
            ]}
        elif method == "getArtists":
            rows = [{"id": f"a{i}", "name": f"Artist {i}"} for i in range(130)]
            data["artists"] = {"index": [{"artist": rows}]}
        elif method == "getArtist":
            data["artist"] = {"id": key, "name": f"Artist {key[1:]}"}
        elif method == "getAlbum":
            data["album"] = {"id": key, "name": "Record", "coverArt": "detail"}
        elif method == "getStarred2":
            data["starred2"] = {"song": favorites.copy()}
            refresh.wait(10)
        elif method == "unstar":
            if not reject.is_set():
                reject.wait(10)
                self.send_error(500)
                return
            favorites[:] = [s for s in favorites if s["id"] != key]
        image = method == "getCoverArt"
        body = art if image else json.dumps({"subsonic-response": data}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "image/png" if image else "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def desktop(app, warm):
    def x(*args):
        return sp.check_output(["xdotool", *map(str, args)], timeout=15, text=True).strip()

    def wait(key, method="getCoverArt", count=1):
        until = time.monotonic() + 10
        while requests.count((method, key)) < count:
            assert app.poll() is None and time.monotonic() < until, (method, key, requests[-12:])
            time.sleep(0.05)
        time.sleep(0.25)

    def click(left, top):
        x("mousemove", left, top, "click", 1, "mousemove", 5, 5)
        time.sleep(0.25)

    def scroll(steps):
        x("mousemove", 1218, 540, "click", "--repeat", steps, "--delay", 55, 5, "mousemove", 5, 5)

    def pixels(area):
        return sp.check_output(["import", "-window", win, "-crop", area, "-depth", "8", "rgb:-"], timeout=5)

    win = x("search", "--sync", "--onlyvisible", "--pid", app.pid).splitlines()[0]
    x("windowfocus", "--sync", win)
    wait(None, "getStarred2")
    x("key", "alt+shift+s")
    time.sleep(0.5)
    assert requests.count(("getStarred2", None)) == 1, requests
    if warm:
        reject.set()
        x("mousemove", 1092, 549, "sleep", 0.2, "click", 1, "mousemove", 5, 5)
        wait("fav2", "unstar")
        assert not favorites
        empty = pixels("300x48+375+525")
        refresh.set()
        wait(None, "getStarred2", 2)
        assert requests.count(("getStarred2", None)) == 2
        assert pixels("300x48+375+525") == empty, "A late refresh restored a removed song."
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        return
    refresh.set()
    wait("fav2")
    x("key", "alt+Left")
    time.sleep(0.5)
    wait("recent0")
    assert ("getCoverArt", "random0") not in requests
    scroll(14)
    wait("random0")
    click(140, 146)
    click(140, 244)
    wait("grid0")
    assert ("getCoverArt", "grid30") not in requests
    click(405, 366)
    wait("detail")
    header = "750x190+355+120"
    detail = pixels(header)
    x("key", "alt+Left")
    time.sleep(0.4)
    assert pixels(header) != detail
    pos = len(requests)
    click(405, 366)
    assert pixels(header) == detail
    assert not any(m in ("getAlbum", "getCoverArt") for m, _ in requests[pos:])
    x("key", "alt+Left")
    time.sleep(0.4)
    scroll(18)
    wait("grid30")
    click(214, 146)
    click(140, 244)
    wait("a0")
    x("mousemove", 405, 366)
    wait("Artist 0", "getTopSongs")
    assert requests.count(("getArtist", "a0")) == 1
    scroll(80)
    wait("a129")
    assert requests.count(("getArtists", None)) == 1
    x("key", "alt+shift+s")
    wait("fav2")
    for song, y in [("fav1", 605), ("fav2", 549)]:
        reject.clear()
        row = "300x163+375+521"
        liked = pixels(row)
        x("mousemove", 1092, y, "sleep", 0.2, "click", 1, "mousemove", 5, 5)
        wait(song, "unstar")
        assert pixels(row) != liked
        reject.set()
        until = time.monotonic() + 5
        while pixels(row) != liked:
            assert time.monotonic() < until, "The failed edit did not restore the song."
            time.sleep(0.1)
        if song == "fav1":
            for _ in range(2):
                x("mousemove", 1092, 549, "sleep", 0.2, "click", 1, "mousemove", 5, 5)
                time.sleep(0.25)
            assert [k for m, k in requests if m == "unstar"] == ["fav1", "fav0", "fav1"]
    x("key", "ctrl+k")
    wait(None, "getGenres")
    x("type", "--delay", 10, "track")
    wait("track", "search3")
    x("key", "ctrl+a", "type", "--delay", 5, "other")
    x("key", "ctrl+a", "BackSpace")
    time.sleep(0.4)
    assert [q for m, q in requests if m == "search3"] == ["track"]
    x("key", "ctrl+w")
    assert app.wait(timeout=10) == 0


if len(sys.argv) == 2:
    os.environ.pop("WAYLAND_DISPLAY", None)
    os.environ.pop("WAYLAND_SOCKET", None)
    os.execvp("dbus-run-session", ["dbus-run-session", "--", "xvfb-run", "-a", "-s",
              "-screen 0 1440x900x24", sys.executable, __file__, sys.argv[1], "xvfb"])
if len(sys.argv) != 3 or sys.argv[2] != "xvfb":
    sys.exit(__doc__)

with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Library) as server:
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        url = f"http://127.0.0.1:{server.server_port}"
        config = Path(tmp) / "navify/config.json"
        config.parent.mkdir()
        settings = dict(queue_sync=False, scrobble=False, banners=False, smooth=False)
        config.write_text(json.dumps(dict(servers=[dict(id="local", url=url)], active="local", settings=settings)))
        env = {k: v for k, v in os.environ.items() if not k.startswith(("NAVIFY", "NAVIDROME"))}
        env.update(XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp, XDG_DATA_HOME=tmp,
                   ICED_BACKEND="tiny-skia", ALSA_CONFIG_PATH=str(root / "crates/audio/tests/null.conf"))
        for warm in (False, True):
            requests.clear()
            refresh.clear()
            with sp.Popen([sys.argv[1]], env=env) as app:
                try:
                    desktop(app, warm)
                finally:
                    refresh.set()
                    if app.poll() is None:
                        app.kill()
    finally:
        reject.set()
        server.shutdown()
        thread.join()
