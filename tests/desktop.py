"""Run with /usr/bin/python3 tests/desktop.py target/debug/navify on Linux."""

import ctypes
import json
import os
import shutil
import signal
import struct
import subprocess as sp
import sys
import tempfile
import threading
import time
import zlib
from array import array
from contextlib import suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from itertools import groupby, pairwise
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

TOTAL_SONGS = 5003
RESTORED = ["a+b", "c &d", "a+b"]
SMART_RULES = {
    "limit": 0,
    "random": False,
    "all": [{"is": {"id": "a"}}, {"isNot": {"albumId": "b"}}, {"is": {"genre": None}}],
}
PACE = '''import os, sys, time
at = time.monotonic()
with open(f"{sys.argv[0]}-{time.monotonic_ns():020}.raw", "wb", 0) as f:
    while data := os.read(0, 3840):
        f.write(data)
        at = max(at + len(data) / 384000, time.monotonic())
        time.sleep(max(0, at - time.monotonic()))
'''

MPRIS = "org.mpris.MediaPlayer2.navify"
PLAYER = "org.mpris.MediaPlayer2.Player"
PROPERTIES = "org.freedesktop.DBus.Properties"
TRAY_ICON = "org.kde.StatusNotifierItem"
TRAY_WATCHER = "org.kde.StatusNotifierWatcher"
DISCONNECTED = (BrokenPipeError, ConnectionResetError)

PARK = ("mousemove", 5, 5)
SONGS = (140, 308)
PLAYLIST = (140, 500)
FIRST_ROW = (488, 549)
SECOND_ROW = (488, 605)
FIRST_SWITCH = (1151, 223)
LIKED_ROWS = "300x163+375+521"
PAGE = "800x500+400+190"

root = Path(__file__).resolve().parents[1]


def png_chunk(kind, data):
    return len(data).to_bytes(4) + kind + data + zlib.crc32(kind + data).to_bytes(4)


def wav_header(codec, rate, bits, size):
    frame = bits // 4
    return struct.pack("<4sI8sIHHIIHH4sI", b"RIFF", size + 36, b"WAVEfmt ", 16, codec, 2,
                       rate, rate * frame, frame, bits, b"data", size)


icon_png = (root / "assets/icons/hicolor/32x32/apps/navify.png").read_bytes()
photo_png = (b"\x89PNG\r\n\x1a\n"
             + png_chunk(b"IHDR", bytes([0, 0, 0, 100, 0, 0, 0, 100, 8, 2, 0, 0, 0]))
             + png_chunk(b"IDAT", zlib.compress((b"\0" + b"\xc8\x28\x28" * 100) * 100))
             + png_chunk(b"IEND", b""))

requests = []
saves = []
writes = []
edits = []
removals = []
covers = []
pages = []
opens = []
lists = {}
faults = {}
sounds = {}
extensions = []
favorites = [dict(id=f"fav{i}", title=f"Favorite {i}", duration=60, starred="2025-01-01")
             for i in range(3)]
mix = favorites.copy()

reject = threading.Event()
refresh = threading.Event()
complete = threading.Event()
loading = threading.Event()
audio = threading.Event()
restore = threading.Event()
accept = threading.Event()
replied = threading.Event()


class Notes(dbus.service.Object):
    titles = []
    markup = "body-markup"

    @dbus.service.method("org.freedesktop.Notifications", in_signature="susssasa{sv}i", out_signature="u")
    def Notify(self, app, old, icon, title, body, actions, hints, timeout):
        self.titles.append(str(title))
        self.body = str(body)
        return 1

    @dbus.service.method("org.freedesktop.Notifications", out_signature="as")
    def GetCapabilities(self):
        return ["body", self.markup]


class Library(BaseHTTPRequestHandler):
    """Answers each Subsonic request with the method of the same name."""

    def log_message(self, *args):
        pass

    def do_POST(self):
        self.do_GET()

    def do_GET(self):
        if self.server.case == "sound" and "/stream" in self.path:
            return self.sound()
        self.delayed = False
        self.url = urlsplit(self.path)
        method = self.url.path.split("/")[-1]
        query = self.url.query
        if self.command == "POST":
            query = self.rfile.read(int(self.headers["Content-Length"])).decode()
        self.args = parse_qs(query, keep_blank_values=method == "savePlayQueue")
        self.query = {k: v[0] for k, v in self.args.items()}
        self.key = self.query.get("id", self.query.get("query", self.query.get("artist")))
        requests.append((method, self.key))
        if self.url.path.startswith("/api/"):
            answer = self.native(method)
        else:
            answer = getattr(self, method.replace("-", "_"), dict)()
        if answer is not None:
            self.send_answer(answer)

    def send_answer(self, answer):
        headers = {"Content-Type": "application/json"}
        if isinstance(answer, bytes):
            headers["Content-Type"] = "image/png"
            body = answer
        elif isinstance(answer, list):
            headers.update({"X-Total-Count": len(answer), "x-nd-authorization": "new"})
            body = json.dumps(answer).encode()
        else:
            body = json.dumps({"subsonic-response": {"status": "ok", **answer}}).encode()
        try:
            self.start(200, {**headers, "Content-Length": len(body)})
            self.wfile.write(body)
        except DISCONNECTED:
            quiet = self.server.case in ("expired", "native")
            if not quiet and (not self.delayed or self.server.case not in ("clear", "move")):
                raise
        finally:
            if self.delayed:
                replied.set()

    def start(self, status, headers):
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name, str(value))
        self.end_headers()

    def hold(self):
        audio.wait(60)
        self.close_connection = True

    def native(self, method):
        if self.server.case == "expired":
            with suppress(*DISCONNECTED):
                self.send_error(401)
            return None
        if method == "playlist":
            return [dict(id="mix", name="Mix", songCount=3, rules=SMART_RULES)]
        if method == "album" and "starred" not in self.query:
            return [dict(id=f"recent{i}", name=f"Album {i}") for i in range(12)]
        return []

    def getOpenSubsonicExtensions(self):
        return {"openSubsonicExtensions": [dict(name=k, versions=[1]) for k in extensions]}

    def getCoverArt(self):
        covers.append((self.key, self.query.get("size")))
        return photo_png if self.server.case.startswith("redraw") else icon_png

    def getPlayQueue(self, name="playQueue"):
        restore.wait(15)
        return {name: self.server.queue}

    def getPlayQueueByIndex(self):
        return self.getPlayQueue("playQueueByIndex")

    def savePlayQueueByIndex(self):
        writes.append((self.query["currentIndex"], self.query["position"], self.args["id"]))
        return {}

    def savePlayQueue(self):
        args, ids = self.args, self.args.get("id", [])
        form = self.headers.get("Content-Type") == "application/x-www-form-urlencoded"
        saves.append((self.query["current"], ids))
        writes.append((self.command, self.url.path, bool(self.url.query), form,
                       args.get("u"), args.get("current"), args.get("position"), ids))
        return {}

    def getInternetRadioStations(self):
        stream = f"http://127.0.0.1:{self.server.server_port}/local-radio"
        stations = [dict(id="fm", name="Local FM", streamUrl=stream)]
        return {"internetRadioStations": {"internetRadioStation": stations}}

    def local_radio(self):
        self.start(200, {"Content-Type": "audio/mpeg", "Content-Length": 8000000})
        self.hold()

    def stream(self):
        if not (self.key or "").startswith("s") and self.key not in RESTORED:
            return {}
        if self.server.case == "tray":
            size = 23040000
            self.start(200, {"Content-Type": "audio/wav", "Content-Length": size + 44})
            with suppress(BrokenPipeError):
                self.wfile.write(wav_header(1, 48000, 16, size) + bytes(576000))
        return self.hold()

    def search3(self):
        if "songOffset" in self.query and not self.query.get("query"):
            start, size = int(self.query["songOffset"]), int(self.query["songCount"])
            if size > 100:
                pages.append(start)
                self.delayed = True
                loading.set()
                complete.wait(15)
            end = min(start + min(size, 1700), TOTAL_SONGS)
            rows = [dict(id=f"s{i}", title=f"Track {i}", duration=120) for i in range(start, end)]
        elif self.server.case == "library":
            rows = [dict(id=f"s{i}", title=f"Track {i}") for i in range(20)]
        else:
            return {}
        return {"searchResult3": {"song": rows}}

    def getPlaylists(self):
        rules = SMART_RULES if self.server.case == "keys" else None
        rows = [dict(id=k, songCount=0, rules=rules, **v) for k, v in lists.items()]
        return {"playlists": {"playlist": rows}}

    def getPlaylist(self):
        entry = mix[1:] if self.server.case == "stale" else mix.copy()
        playlist = dict(id=self.key, name=lists[self.key]["name"], songCount=3, duration=180, entry=entry)
        if self.server.case in ("native", "stale"):
            refresh.wait(15)
        return {"playlist": playlist}

    def createPlaylist(self):
        lists["new"] = dict(name=self.query["name"], public=False)
        return {"playlist": dict(id="new", name=self.query["name"])}

    def updatePlaylist(self):
        playlist = self.query["playlistId"]
        if "name" in self.query:
            lists[playlist] = dict(name=self.query["name"], public=self.query["public"] == "true")
        if "songIdToAdd" in self.args:
            edits.append((playlist, self.args["songIdToAdd"]))
        removals.extend(self.args.get("songIndexToRemove", []))
        return {}

    def deletePlaylist(self):
        del lists[self.key]
        return {}

    def getScanStatus(self):
        return {"scanStatus": dict(scanning=False, lastScan="2026")}

    def getAlbumList2(self):
        if self.server.case == "expired":
            refresh.wait(10)
        start, size = int(self.query["offset"]), int(self.query["size"])
        shelf = size == 12 and not start
        tag = self.query["type"] if shelf else "grid"
        end = 12 if shelf else min(31, start + min(7, size))
        return {"albumList2": {"album": [dict(id=f"{tag}{i}", name=f"Album {i}") for i in range(start, end)]}}

    def getLyricsBySongId(self):
        if self.server.case != "lyrics":
            return {}
        lines = [dict(value="\u05e9\u05dc\u05d5\u05dd"), dict(value="Hello")]
        return {"lyricsList": {"structuredLyrics": [dict(synced=False, lang="he", line=lines)]}}

    def getArtists(self):
        rows = [dict(id=f"a{i}", name=f"Artist {i}") for i in range(130)]
        return {"artists": {"index": [{"artist": rows}]}}

    def getArtist(self):
        return {"artist": dict(id=self.key, name=f"Artist {self.key[1:]}")}

    def getAlbum(self):
        return {"album": dict(id=self.key, name="Record", coverArt="detail")}

    def getStarred2(self):
        rows = favorites.copy()
        if self.server.case == "hover":
            rows = [dict(id="recent0", title="Same song ID", starred="2025-01-01")]
        refresh.wait(10)
        return {"starred2": {"song": rows}}

    def star(self, method="star"):
        if self.server.case == "hover":
            accept.wait(15)
            edits.append((method, {k: v for k, v in self.args.items() if k in ("id", "albumId", "artistId")}))
        return {}

    def unstar(self):
        if self.server.case == "hover":
            return self.star("unstar")
        if not reject.is_set():
            reject.wait(10)
            return self.send_error(500)
        favorites[:] = [s for s in favorites if s["id"] != self.key]
        return {}

    def sound(self):
        query = parse_qs(urlsplit(self.path).query)
        key = query["id"][0]
        body = sounds[key]
        if "plain" in faults:
            return self.sound_without_length(key, body, int(query.get("timeOffset", [0])[0]))
        start, _, end = self.headers.get("Range", "bytes=0-")[6:].partition("-")
        start, end = (int(start), int(end or len(body)) + 1) if start else (len(body) - int(end), len(body))
        end = min(end, len(body))
        time.sleep(0.1)
        if start >= faults.get(("stall", key), len(body)):
            audio.wait(60)
        headers = {"Content-Type": "audio/wav", "Content-Range": f"bytes {start}-{end - 1}/{len(body)}",
                   "Content-Length": end - start}
        if start < faults.get(("cut", key), end) < end:
            end = faults.pop(("cut", key))
            self.close_connection = True
        with suppress(*DISCONNECTED):
            self.start(206, headers)
            self.wfile.write(body[start:end])

    def sound_without_length(self, key, body, second):
        opens.append((key, second))
        time.sleep(0.4)
        rate = int.from_bytes(body[24:28], "little")
        body = body[:44] + body[44 + second * 8 * rate:]
        with suppress(*DISCONNECTED):
            self.start(200, {})
            self.wfile.write(body[:18500])
            time.sleep(0.3)
            self.wfile.write(body[18500:])


def xdo(*args):
    return sp.check_output(["xdotool", *map(str, args)], timeout=15, text=True).strip()


def wait_for(done, message, seconds=5, step=0.05):
    until = time.monotonic() + seconds
    while not done():
        in_time = app.poll() is None and time.monotonic() < until
        assert in_time, message() if callable(message) else message
        time.sleep(step)


def wait(key, method="getCoverArt", count=1):
    wait_for(lambda: requests.count((method, key)) >= count, lambda: (method, key, requests[-12:]), 10)
    time.sleep(0.25)


def keys_of(method):
    return [key for name, key in requests if name == method]


def click(left, top):
    xdo("mousemove", left, top, "click", 1, *PARK)
    time.sleep(0.25)


def double_click(left, top):
    xdo("mousemove", left, top, "click", "--repeat", 2, "--delay", 90, 1, *PARK)


def right_click(left, top):
    xdo("mousemove", left, top, "click", 3, "sleep", 0.3)


def scroll(steps):
    down = steps > 0
    xdo("mousemove", 1218, 540, "click", "--repeat", abs(steps), "--delay",
        55 if down else 20, 5 if down else 4, *PARK)


def press(*keys, pause):
    xdo("key", *keys)
    time.sleep(pause)


def find_window(app):
    return xdo("search", "--sync", "--onlyvisible", "--pid", app.pid).splitlines()[0]


def pixels(area):
    return sp.check_output(["import", "-window", win, "-crop", area, "-depth", "8", "rgb:-"], timeout=5)


def wait_pixels(area, expected):
    wait_for(lambda: pixels(area) == expected, f"The view did not return to its previous state: {area}", step=0.1)


def one_color(area):
    return len(set(pixels(area))) == 1


def is_gap(left):
    return pixels(f"8x100+{left}+130") == bytes(8 * 100 * 3)


def wait_for_exit():
    assert app.wait(timeout=10) == 0


def quit_app():
    xdo("key", "ctrl+w")
    wait_for_exit()


def saved_pages():
    data = (Path(env["XDG_CACHE_HOME"]) / "navify/data").read_bytes()
    return json.loads(zlib.decompress(data, -15))["data"]


def media_player():
    wait_for(lambda: bus.name_has_owner(MPRIS), "no MPRIS owner")
    return bus.get_object(MPRIS, "/org/mpris/MediaPlayer2", introspect=False)


def media_property(player, name):
    return player.Get(PLAYER, name, dbus_interface=PROPERTIES)


def desktop(app, case):
    global win
    win = find_window(app)
    xdo("windowfocus", "--sync", win)
    globals()[f"case_{case.split()[0]}"]()


def restored_songs():
    return [dict(id=k, title=k, duration=60) for k in RESTORED]


def use_saved_pages():
    refresh.clear()
    folder = Path(env["XDG_CACHE_HOME"]) / "navify"
    folder.mkdir(parents=True)
    shutil.copy(Path(tmp) / "navify/data", folder)


def open_liked_songs():
    wait(None, "getStarred2")
    press("alt+shift+s", pause=0.5)
    assert requests.count(("getStarred2", None)) == 1, requests


def play_partial():
    double_click(*SECOND_ROW)
    assert loading.wait(5)
    wait("s1", "stream")
    xdo("key", "space")
    wait("s0", "savePlayQueue")
    assert saves == [("s1", [f"s{i}" for i in range(100)])], saves


def toggle_like(top):
    xdo("mousemove", 1092, top, "sleep", 0.2, "click", 1, *PARK)


def case_cold():
    open_liked_songs()
    refresh.set()
    wait("fav2")
    check_home_and_albums()
    check_artists()
    xdo("key", "alt+shift+s")
    wait("fav2")
    check_add_to_playlist()
    check_likes_after_errors()
    check_playlist_filter()
    check_search()
    quit_app()
    assert not writes


def check_home_and_albums():
    press("alt+Left", pause=0.5)
    wait("recent0")
    assert ("getCoverArt", "random0") not in requests
    assert pixels("6x9+349+390") == pixels("6x9+339+390"), "A small cover is left of its card."
    assert pixels("3x9+361+390") == pixels("3x9+1006+390"), "The last card is not full."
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
    press("alt+Left", pause=0.4)
    assert pixels(header) != detail
    before = len(requests)
    click(405, 366)
    assert pixels(header) == detail
    assert not any(m in ("getAlbum", "getCoverArt") for m, _ in requests[before:])
    press("alt+Left", pause=0.4)
    scroll(18)
    wait("grid30")


def check_artists():
    click(214, 146)
    click(140, 244)
    wait("a0")
    xdo("mousemove", 405, 366)
    wait("Artist 0", "getTopSongs")
    assert requests.count(("getArtist", "a0")) == 1
    scroll(80)
    wait("a129")
    assert requests.count(("getArtists", None)) == 1


def check_add_to_playlist():
    unselected = pixels(LIKED_ROWS)
    press("ctrl+a", pause=0.3)
    right_click(480, 549)
    xdo("mousemove", 580, 581, "sleep", 0.4, "mousemove", 770, 581, "sleep", 0.3,
        "mousemove", 810, 660, "sleep", 0.3, "click", 1, *PARK)
    wait(None, "updatePlaylist")
    assert edits == [("mix", ["fav0", "fav1", "fav2"])], edits
    xdo("key", "Escape")
    wait_pixels(LIKED_ROWS, unselected)


def check_likes_after_errors():
    for song, top in [("fav1", 605), ("fav2", 549)]:
        reject.clear()
        liked = pixels(LIKED_ROWS)
        toggle_like(top)
        wait(song, "unstar")
        assert pixels(LIKED_ROWS) != liked
        reject.set()
        wait_pixels(LIKED_ROWS, liked)
        if song == "fav1":
            for _ in range(2):
                toggle_like(549)
                time.sleep(0.25)
            assert keys_of("unstar") == ["fav1", "fav0", "fav1"]


def check_playlist_filter():
    press("alt+shift+h", pause=0.6)
    scroll(-40)
    time.sleep(0.4)
    click(664, 112)
    wait("mix", "getPlaylist")
    press("ctrl+f", pause=0.3)
    xdo("type", "--delay", 10, "absent")
    time.sleep(0.5)
    before = len(requests)
    click(369, 421)
    time.sleep(0.5)
    assert requests.count(("getPlaylist", "mix")) == 1, requests[-8:]
    assert not any(m == "stream" for m, _ in requests[before:]), requests[before:]
    press("ctrl+f", pause=0.2)
    xdo("key", "ctrl+a")
    xdo("type", "--delay", 10, "favorite 1")
    time.sleep(0.5)
    right_click(480, 599)
    xdo("mousemove", 600, 287, "click", 1, *PARK)
    wait(None, "updatePlaylist", 2)
    assert removals == ["1"], removals
    press("Escape", pause=0.3)


def check_search():
    xdo("key", "ctrl+l")
    wait(None, "getGenres")
    xdo("type", "--delay", 10, "track")
    wait("track", "search3")
    xdo("key", "ctrl+a", "type", "--delay", 5, "other")
    press("ctrl+a", "BackSpace", pause=0.4)
    assert keys_of("search3") == ["track"]
    xdo("key", "ctrl+k", "sleep", 0.3, "key", "Down", "key", "Return")
    wait("recent1", "getAlbum")


def prepare_warm():
    extensions.append("formPost")


def case_warm():
    open_liked_songs()
    check_unlike_before_refresh()
    check_narrow_window()
    check_play_all_songs()
    check_visible_covers()
    check_queue_panel()
    check_lyrics_page()
    click(*SONGS)
    wait("s1")
    streams = requests.count(("stream", "s0"))
    double_click(*FIRST_ROW)
    wait("s0", "stream", streams + 1)
    quit_app()
    assert writes[-1][:4] == ("POST", "/rest/savePlayQueue", False, True), writes[-1]


def check_unlike_before_refresh():
    last_row = "300x48+375+525"
    reject.set()
    toggle_like(549)
    wait("fav2", "unstar")
    assert not favorites
    empty = pixels(last_row)
    refresh.set()
    wait(None, "getStarred2", 2)
    assert requests.count(("getStarred2", None)) == 2
    assert pixels(last_row) == empty, "A late refresh restored a removed song."


def check_narrow_window():
    xdo("windowsize", "--sync", win, 1000, 800)
    time.sleep(0.4)
    assert is_gap(308)
    assert not is_gap(80)
    press("alt+shift+q", pause=0.4)
    assert is_gap(80)
    assert is_gap(664)
    assert not is_gap(308)
    xdo("key", "alt+shift+q")
    xdo("windowsize", "--sync", win, 1280, 800)
    time.sleep(0.4)


def check_play_all_songs():
    click(*SONGS)
    wait("s1")
    wait("s0")
    assert ("s0", "128") in covers and ("s1", "128") in covers
    assert all(k for k, _ in covers), covers
    assert ("getCoverArt", "s99") not in requests
    play_partial()
    complete.set()
    wait("s0", "savePlayQueue", 2)
    assert saves[-1] == ("s1", [f"s{i}" for i in range(TOTAL_SONGS)]), saves[-1][:1]
    click(*FIRST_ROW)
    xdo("mousemove", *SECOND_ROW, "keydown", "shift", "click", 1, "keyup", "shift", *PARK)
    time.sleep(0.25)
    right_click(*FIRST_ROW)
    click(600, 700)
    xdo("key", "space", "sleep", 0.3, "key", "space")
    wait("s0", "savePlayQueue", 3)
    expected = ["s0", "s1", "s0", "s1"] + [f"s{i}" for i in range(2, TOTAL_SONGS)]
    assert saves[-1] == ("s1", expected), saves[-1]
    press("Escape", pause=0.2)


def check_visible_covers():
    for _ in range(22):
        if ("getCoverArt", "s70") in requests:
            break
        scroll(2)
        time.sleep(0.12)
    wait("s70")
    assert ("s70", "128") in covers
    assert ("getCoverArt", "s99") not in requests
    assert covers.count(("s0", "128")) == 1
    scroll(-40)
    time.sleep(0.4)
    assert ("getCoverArt", "s99") not in requests


def check_queue_panel():
    press("alt+shift+q", pause=0.4)
    assert ("getCoverArt", "s99") not in requests
    panel = "270x440+970+194"
    top = pixels(panel)
    scroll(60)
    wait("s99")
    assert ("s99", "128") in covers
    time.sleep(0.4)
    bottom = pixels(panel)
    assert bottom != top
    click(1100, 99)
    time.sleep(0.3)
    assert pixels(panel) != bottom
    click(1000, 99)
    wait_pixels(panel, bottom)
    press("alt+shift+q", pause=0.3)


def check_lyrics_page():
    xdo("key", "alt+shift+j")
    wait("s1", "getLyricsBySongId")
    press("alt+shift+j", pause=0.3)
    click(140, 437)
    wait(None, "getInternetRadioStations")
    click(480, 230)
    wait(None, "local-radio")
    press("alt+shift+j", pause=0.3)
    main = "400x180+336+124"
    before = pixels(main)
    click(1027, 756)
    assert pixels(main) != before
    press("alt+Left", pause=0.4)
    assert pixels(main) == before
    assert keys_of("getLyricsBySongId") == ["s1"]
    press("alt+shift+j", pause=0.3)


def restore_queue(position):
    restore.clear()
    server.queue = dict(entry=restored_songs(), current=RESTORED[1], position=position)


def check_restored_queue(method, position):
    wait(None, "getOpenSubsonicExtensions")
    wait(None, "getPlayQueue")
    dot = "6x6+549+756"
    off = pixels(dot)
    xdo("key", "ctrl+s", "sleep", 0.3)
    on = pixels(dot)
    assert on != off
    restore.set()
    wait("c &d", "stream")
    assert pixels(dot) == on, "The restored queue stopped shuffle."
    assert not writes
    xdo("key", "shift+Left")
    quit_app()
    post = method == "POST"
    assert writes == [(method, "/rest/savePlayQueue", not post, post,
                       ["test user"], ["c &d"], [position], RESTORED)], writes


def prepare_get():
    restore_queue(6234)


def case_get():
    check_restored_queue("GET", "1234")


def prepare_post():
    extensions.append("formPost")
    restore_queue(6233)


def case_post():
    check_restored_queue("POST", "1233")


def prepare_index():
    extensions.append("indexBasedQueue")
    server.queue = dict(entry=restored_songs(), current=RESTORED[2], currentIndex=2, position=6233)


def case_index():
    wait("a+b", "stream")
    xdo("key", "shift+Left")
    quit_app()
    assert writes == [("2", "1233", RESTORED)], writes


def prepare_keys():
    bus.request_name(MPRIS)


def case_keys():
    wait(None, "getStarred2")
    assert bus.name_has_owner(f"{MPRIS}.instance{app.pid}")
    bus.release_name(MPRIS)
    xdo(*PARK, "key", "ctrl+comma")
    wait(None, "getGenres")
    check_shortcut_settings()
    check_shortcuts_dialog()
    xdo("key", "ctrl+f", "key", "ctrl+a", "type", "{}")
    xdo("key", "ctrl+a", "key", "ctrl+c", "type", "--delay", 35, "clipboard")
    time.sleep(0.4)
    click(*FIRST_SWITCH)
    check_clear_cache()
    find_setting("shuffle")
    click(*FIRST_SWITCH)
    click(399, 31)
    sp.check_call(["setxkbmap", "ru"])
    xdo("sleep", 0.3, "key", "ctrl+45", "sleep", 0.35)
    sp.check_call(["setxkbmap", "us"])
    xdo("sleep", 0.3, "type", "--delay", 20, "needle")
    wait("needle", "search3")
    quit_app()
    rules = saved_pages()["lib"]["playlists"][0]["rules"]
    assert rules == SMART_RULES, rules
    assert json.loads(config.read_text())["settings"]["keys"] == {"shuffle": "C+R", "repeat": ""}


def find_setting(text):
    xdo("key", "ctrl+f", "key", "ctrl+a", "type", "--delay", 35, text)
    time.sleep(0.4)


def check_shortcut_settings():
    xdo("key", "ctrl+f", "sleep", 0.3, "type", "--delay", 35, "shuffle")
    time.sleep(0.4)
    area = "840x130+350+162"
    controls = "198x40+541+722"
    normal = pixels(controls)
    filtered = pixels(area)
    xdo("mousemove", *FIRST_SWITCH, "click", 1, *PARK, "sleep", 0.25, "key", "Escape")
    time.sleep(0.3)
    wait_pixels(area, filtered)
    click(*FIRST_SWITCH)
    assert pixels(area) != filtered
    xdo("key", "Tab")
    wait_pixels(area, filtered)
    press("ctrl+s", pause=0.3)
    assert pixels(controls) != normal
    click(*FIRST_SWITCH)
    xdo("key", "Num_Lock", "key", "Num_Lock", "key", "ctrl+r")
    time.sleep(0.3)
    assert pixels(area) != filtered
    xdo("key", "ctrl+r")
    wait_pixels(controls, normal)
    xdo("key", "ctrl+s", "sleep", 0.25)
    assert pixels(controls) == normal


def check_shortcuts_dialog():
    xdo("key", "ctrl+slash", "sleep", 0.35)
    dialog = "450x390+410+144"
    shown = pixels(dialog)
    xdo("key", "ctrl+n", "key", "alt+Left", "sleep", 0.25)
    assert pixels(dialog) == shown
    assert not keys_of("createPlaylist")
    xdo("key", "ctrl+slash", "sleep", 0.25)
    assert pixels(dialog) != shown


def check_clear_cache():
    files = Path(env["XDG_CACHE_HOME"]) / "navify/covers/local"

    def write():
        with suppress(FileNotFoundError):
            for i in range(100_000):
                (files / f"new{i}").write_bytes(icon_png)
                time.sleep(0.0005)

    download = threading.Thread(target=write, daemon=True)
    download.start()
    find_setting("cover cache")
    click(*FIRST_SWITCH)
    download.join(5)
    assert not files.exists(), "The app did not clear the cover cache."


def open_partial_queue():
    wait(None, "getStarred2")
    wait("newest0")
    click(*SONGS)
    wait("s1")
    play_partial()


def case_clear():
    open_partial_queue()
    xdo("key", "alt+shift+q", "sleep", 0.45)
    click(1211, 257)
    check_late_songs(([""], ["0"], []))


def case_move():
    open_partial_queue()
    xdo("key", "alt+shift+q", "sleep", 0.45)
    first, third = "95x30+1028+292", "95x30+1028+356"
    moved = pixels(third)
    assert moved != pixels(first)
    xdo("mousemove", 1060, 308, "mousedown", 1, "sleep", 0.2, "mousemove", 1060, 340,
        "sleep", 0.1, "mousemove", 1060, 372, "sleep", 0.1, "mousemove", 1060, 404,
        "sleep", 0.1, "mousemove", 1060, 436, "sleep", 0.2, "mouseup", 1, "sleep", 0.3,
        *PARK, "sleep", 0.3)
    wait_pixels(first, moved)
    assert one_color("1x400+966+240"), "A row is lit without the pointer."
    ids = [f"s{i}" for i in range(100)]
    ids.insert(4, ids.pop(2))
    check_late_songs((["s1"], writes[0][6], ids))


def check_late_songs(expected):
    complete.set()
    assert replied.wait(5)
    time.sleep(0.55)
    quit_app()
    assert pages == [0], pages
    assert len(writes) == 2 and writes[-1][5:] == expected, writes


def case_shuffle():
    open_partial_queue()
    xdo("key", "ctrl+s", "key", "alt+shift+q", "sleep", 0.45)
    right_click(1060, 308)
    complete.set()
    assert replied.wait(5)
    time.sleep(0.5)
    xdo("mousemove", 915, 380, "click", 1)
    wait_for(lambda: len(saves) >= 2, "The queue is not saved after the removal.", 10)
    _, ids = saves[-1]
    removed = {f"s{i}" for i in range(TOTAL_SONGS)} - set(ids)
    assert len(ids) == TOTAL_SONGS - 1 and int(removed.pop()[1:]) < 100, saves[-1]
    quit_app()


def prepare_stale():
    use_saved_pages()


def case_stale():
    wait(None, "getStarred2")
    click(*PLAYLIST)
    wait("mix", "getPlaylist")
    click(480, 592)
    xdo("key", "Delete", "sleep", 0.5)
    refresh.set()
    time.sleep(1)
    assert not removals, "The app removed a song that the user did not select."
    quit_app()


def prepare_late():
    use_saved_pages()


def case_late():
    wait(None, "getStarred2")
    xdo("key", "ctrl+n")
    wait(None, "createPlaylist")
    right_click(140, 565)
    click(220, 451)
    wait(None, "updatePlaylist")
    right_click(*PLAYLIST)
    click(204, 305)
    xdo("key", "Return")
    wait("mix", "deletePlaylist")
    refresh.set()
    wait(None, "getPlaylists", 2)
    quit_app()
    saved = saved_pages()["lib"]["playlists"]
    assert [(p["id"], p.get("public")) for p in saved] == [("new", True)], saved


def prepare_hover():
    server.private_bus = sp.Popen(["dbus-daemon", "--session", "--nofork", "--print-address"],
                                  stdout=sp.PIPE, text=True)
    env["DBUS_SESSION_BUS_ADDRESS"] = server.private_bus.stdout.readline().strip()


def case_hover():
    wait("recent0")
    xdo(*PARK, "sleep", 0.25)
    xdo("mousemove", 872, 109, "sleep", 0.04, *PARK)
    time.sleep(0.35)
    assert ("getAlbum", "recent0") not in requests, requests
    xdo("mousemove", 872, 109)
    wait("recent0", "getAlbum")
    xdo("mousemove", *PLAYLIST)
    wait("mix", "getPlaylist")
    xdo("mousemove", 645, 107, "sleep", 0.4)
    click(645, 107)
    assert requests.count(("getPlaylist", "mix")) == 1, requests
    assert requests.count(("getAlbum", "recent0")) == 1, requests
    xdo("key", "alt+Left", "sleep", 0.35)
    click(870, 109)
    wait("detail")
    heart = (490, 421)
    click(*heart)
    wait(None, "star")
    click(*heart)
    time.sleep(0.5)
    assert ("unstar", None) not in requests, "The changes of one album overlap."
    accept.set()
    wait(None, "unstar")
    assert edits == [(m, {"albumId": ["recent0"]}) for m in ("star", "unstar")], edits
    assert not writes
    xdo(*PARK)
    server.private_bus.terminate()
    server.private_bus.wait()
    xdo("sleep", 0.3, "key", "ctrl+Down", "sleep", 0.4)
    toast = "760x44+260+653"
    message = pixels(toast)
    xdo("sleep", 5.5)
    assert pixels(toast) != message, "The message about the media controls stays."
    quit_app()


def prepare_library():
    lists.update({f"p{i}": dict(name=f"List {i}", public=False) for i in range(40)})


def case_library():
    wait(None, "getStarred2")
    wait("mix")
    check_playlist_finder()
    check_scroll_bar()
    check_selected_row()
    click(640, 37)
    xdo("type", "Track")
    time.sleep(0.5)
    click(392, 100)
    check_selected_row()
    xdo("key", "ctrl+k", "sleep", 0.3, "type", "--delay", 35, "list 17")
    wait("list 17", "search3")
    assert ("getPlaylist", "p17") not in requests
    xdo("key", "Return")
    wait("p17", "getPlaylist")
    quit_app()


def check_playlist_finder():
    rows = "180x400+84+230"
    title = "300x60+320+60"
    finder = (40, 190)
    top = pixels(rows)
    xdo("mousemove", *PLAYLIST, "click", "--repeat", 40, "--delay", 20, 5, *PARK)
    wait("p39")
    low = pixels(rows)
    assert low != top
    click(*finder)
    assert pixels(rows) == low, "The search field moved the library list."
    xdo("type", "List")
    time.sleep(0.4)
    found = pixels(rows)
    xdo("mousemove", *PLAYLIST, "click", "--repeat", 40, "--delay", 20, 4, *PARK)
    wait_pixels(rows, found)
    page = pixels(title)
    for keys in ("ctrl+comma", "alt+shift+h"):
        xdo("key", keys, "sleep", 0.5)
        assert pixels(rows) == found, f"{keys} changed the text of the search field."
        assert pixels(title) != page, f"{keys} did nothing in a text field."
        page = pixels(title)
    click(*finder)
    press("ctrl+a", "BackSpace", "Escape", pause=0.4)


def check_scroll_bar():
    known = requests.count(("search3", None))
    click(*SONGS)
    wait(None, "search3", known + 1)
    top = pixels(PAGE)
    xdo("mousemove", 1227, 120, "sleep", 0.2, "mousedown", 1, "sleep", 0.1, "mousemove", 1227, 250,
        "sleep", 0.1, "mousemove", 1227, 333, "sleep", 0.2)
    app.send_signal(signal.SIGSTOP)
    xdo("mousemove", 1227, 334, "mouseup", 1, *PARK)
    app.send_signal(signal.SIGCONT)
    time.sleep(0.4)
    old = top
    while (new := pixels(PAGE)) != old:
        old = new
        time.sleep(1)
    assert old != top, "The list moved after the release of the scroll bar."
    xdo("key", "alt+shift+h", "sleep", 0.5, "key", "alt+Left")
    wait_pixels(PAGE, old)


def check_selected_row():
    menu_button = "16x8+1168+678"
    xdo("mousemove", 700, 590, "click", 1, *PARK, "key", "Down", "Down", "Down")
    time.sleep(0.4)
    row = pixels("1x50+346+659")
    assert min(row) == max(row) > 80, "The selected row is not fully in view."
    assert one_color(menu_button), "A row without the pointer shows its menu button."
    xdo("mousemove", 600, 684, "click", 3, "sleep", 0.2, "mousemove", 660, 600, "sleep", 0.4)
    assert not one_color(menu_button), "The row of the open menu does not show its buttons."
    xdo("key", "Escape", "sleep", 0.4)
    assert one_color(menu_button), "The row of the closed menu shows its menu button."


def prepare_lyrics():
    settings.update(lyrics_align=2, smooth=True)
    server.queue = dict(entry=[dict(id="s1", title="Song", duration=0)], current="s1", position=30000)


def case_lyrics():
    wait("s1")
    click(1027, 756)
    wait("s1", "getLyricsBySongId")
    assert max(pixels("8x2+640+775")) < 200, "The progress bar of a song with no length is full."
    for top in (112, 170):
        line = pixels(f"60x40+1108+{top}")
        assert line.count(line[:3]) * 3 < len(line), f"The line at {top} is not at the right edge."
    click(*SONGS)
    wait("s3")
    time.sleep(0.5)
    old = pixels(PAGE)
    xdo("key", "alt+shift+h", "sleep", 0.5)
    app.send_signal(signal.SIGSTOP)
    xdo("mousemove", 700, 400, "click", "--repeat", 3, 5, "key", "alt+Left", *PARK)
    app.send_signal(signal.SIGCONT)
    time.sleep(1)
    assert pixels(PAGE) == old, "The wheel scroll continued on the next page."
    quit_app()


def prepare_redraw():
    settings["zoom"] = float(server.case.split()[1])
    server.queue = dict(entry=restored_songs(), current=RESTORED[2], currentIndex=2, position=6233)


def case_redraw():
    wait(None, "getStarred2")
    wait("recent0")
    time.sleep(0.4)
    if settings["zoom"] == 1.0:
        for left, top in ((565, 88), (356, 299)):
            corner, edge = pixels(f"1x1+{left}+{top}"), pixels(f"1x1+{left + 20}+{top}")
            assert corner != edge, f"The cover at {left}, {top} has no round corner."
    size = xdo("getwindowgeometry", "--shell", win).split("WIDTH=")[1]
    width, height = map(int, size.replace("HEIGHT=", "").split()[:2])
    for step, args in enumerate([
        ("mousemove", 700, 300), ("mousemove", 400, 120), ("click", "--repeat", 3, 5), ("click", 3),
        ("mousemove", 450, 200), ("key", "Escape"), ("key", "ctrl+slash"), ("click", "--repeat", 2, 5),
        ("key", "ctrl+slash"), ("key", "alt+shift+s"), ("mousemove", 1100, 560), ("key", "alt+shift+q"),
        ("key", "alt+shift+h"), ("mousemove", 700, 500, "click", "--repeat", 4, 5),
        ("key", "ctrl+comma"), ("mousemove", 700, 400),
        ("click", "--repeat", 7, 5), ("click", "--repeat", 2, 4), ("key", "alt+shift+l"),
        ("mousemove", 700, 776), ("mousemove", 560, 776), ("key", "ctrl+k"), ("key", "Down"),
        ("mousemove", 640, 330), ("key", "Escape"),
    ]):
        xdo(*args)
        time.sleep(0.45)
        check_full_redraw(f"{server.case} step {step} {args}", width, height,
                          blinks=12 if {"ctrl+k", "Down", 330} & set(args) else 0)
    check_card_hover(f"{width - 330}x{height - 250}+320+110")
    quit_app()


def check_full_redraw(step, width, height, blinks):
    window = f"{width}x{height}+0+0"
    partial = pixels(window)
    xdo("windowsize", "--sync", win, width, height - 1, "sleep", 0.15,
        "windowsize", "--sync", win, width, height, "sleep", 0.45)
    full = pixels(window)
    while full != partial and blinks:
        blinks -= 1
        time.sleep(0.1)
        full = pixels(window)
    if full != partial:
        bad = [i // 3 for i in range(0, len(full), 3) if full[i:i + 3] != partial[i:i + 3]]
        assert not bad, f"{step}: {len(bad)} pixels are old, first {divmod(bad[0], width)}"


def check_card_hover(card):
    def cpu_ticks():
        return sum(map(int, Path(f"/proc/{app.pid}/stat").read_text().split()[13:15]))

    xdo("key", "alt+shift+h", *PARK, "sleep", 0.6)
    idle = pixels(card)
    xdo("mousemove", 400, 400, "sleep", 1)
    assert pixels(card) != idle
    start = cpu_ticks()
    time.sleep(1)
    assert cpu_ticks() - start <= 1, "The hover animation of a card does not stop."
    xdo(*PARK, "sleep", 0.6)
    assert pixels(card) == idle, "The card keeps its play button."


def prepare_native():
    server_config["native"] = True


def case_native():
    rows = "700x163+355+521"
    wait("recent0")
    click(*PLAYLIST)
    wait("mix", "getPlaylist")
    shown = bytes(1)
    until = time.monotonic() + 5
    while max(now := pixels(rows)) < 250 or now != shown:
        assert time.monotonic() < until, "The app did not show the playlist."
        shown = now
        time.sleep(0.1)
    refresh.clear()
    complete.set()
    wait(None, "search3", 5)
    time.sleep(0.5)
    assert pixels(rows) == shown, "The library index cleared the playlist."
    refresh.set()
    click(1245, 31)
    click(1000, 248)
    wait(None, "getStarred2", 2)
    wait_for(lambda: json.loads(config.read_text())["active"] == "other", config.read_text, step=0.02)
    token = json.loads(config.read_text())["servers"][0]["jwt"]
    assert token == "new", "The switch to a different server lost the new session token."
    quit_app()


def prepare_expired():
    server_config["native"] = True
    refresh.clear()
    env["XDG_CACHE_HOME"] = tmp
    for file in (Path(tmp) / "navify/covers/local").glob("recent0-*"):
        file.write_bytes(b"damaged")


def case_expired():
    wait(None, "getAlbumList2")
    cards = "880x30+340+500"
    home = pixels(cards)
    refresh.set()
    wait(None, "getStarred2")
    assert pixels(cards) == home, "The expired session cleared the home page."
    assert ("getCoverArt", "recent0") in requests, "The app did not replace a damaged cover."
    complete.set()
    assert replied.wait(5)
    quit_app()


def playing_cover():
    return Path(tmp) / "tray cache/navify/covers/local/s1-640"


def prepare_tray():
    bus.request_name("org.freedesktop.Notifications")
    bus.notes = Notes(bus, "/org/freedesktop/Notifications")
    songs = [dict(id=f"s{i}", title=f"Song {i}", duration=120, artist="<A> & B") for i in range(1, 5)]
    server.queue = dict(entry=songs, current="s1", position=0)
    env["XDG_CACHE_HOME"] = str(Path(tmp) / "tray cache")
    cover = playing_cover()
    cover.parent.mkdir(parents=True, exist_ok=True)
    cover.write_bytes(icon_png)
    (cover.parent / "accents").write_text("s1 ff0000\n")
    settings.update(tray=True, notify=True)


def case_tray():
    wait("s1", "stream")
    assert bus.request_name(TRAY_WATCHER) == 1
    player = media_player()

    def metadata():
        return media_property(player, "Metadata")

    wait_for(lambda: metadata().get("mpris:artUrl") == playing_cover().as_uri(), metadata)
    assert ("getCoverArt", "s1") not in requests
    name = f"{TRAY_ICON}-{app.pid}-1"
    menu = bus.get_object(name, "/Menu", introspect=False)
    icon = bus.get_object(name, "/StatusNotifierItem", introspect=False)
    loop = GLib.MainLoop()
    states = []
    moves = []

    def changed(interface, properties, invalid):
        if "PlaybackStatus" in properties:
            states.append(str(properties["PlaybackStatus"]))
            loop.quit()

    def toggle(action, state):
        states.clear()
        action()
        timeout = GLib.timeout_add(750, loop.quit)
        loop.run()
        assert states == [state], states
        GLib.source_remove(timeout)

    def settle():
        quiet = time.monotonic() + 0.3
        while time.monotonic() < quiet:
            GLib.MainContext.default().iteration(False)
            time.sleep(0.01)

    def position():
        return int(media_property(player, "Position"))

    def select(item):
        menu.Event(dbus.Int32(item), "clicked", dbus.Int32(0, variant_level=1), dbus.UInt32(0),
                   dbus_interface="com.canonical.dbusmenu")

    changes = bus.add_signal_receiver(changed, signal_name="PropertiesChanged",
                                      dbus_interface=PROPERTIES, path="/org/mpris/MediaPlayer2")
    bus.add_signal_receiver(lambda at: moves.append(int(at)), "Seeked", PLAYER)
    toggle(lambda: select(2), "Playing")
    wait_for(lambda: position() >= 1_000_000, "The position does not change during playback.")
    toggle(lambda: xdo("keydown", "space", "sleep", 1, "keyup", "space"), "Paused")
    settle()
    assert states == ["Paused"], "A held key changes the playback more than one time."
    xdo("key", "shift+Right")
    settle()
    assert moves and moves[-1] == position() > 5_000_000, (moves, position())

    toggle(lambda: select(2), "Playing")
    xdo("key", "ctrl+w")
    wait("s1", "savePlayQueue")
    assert sp.run(["xdotool", "search", "--onlyvisible", "--pid", str(app.pid)],
                  stdout=sp.DEVNULL).returncode == 1
    assert app.poll() is None
    toggle(lambda: select(2), "Paused")
    wait("s1", "savePlayQueue", 2)
    toggle(lambda: icon.SecondaryActivate(1, 1, dbus_interface=TRAY_ICON), "Playing")
    toggle(lambda: select(2), "Paused")

    track = dbus.ObjectPath(str(metadata()["mpris:trackid"]))
    player.SetPosition(track, dbus.Int64(30_000_000), dbus_interface=PLAYER)
    wait_for(lambda: position() >= 29_000_000, "SetPosition did not change the position")
    player.SetPosition(dbus.ObjectPath("/stale"), dbus.Int64(60_000_000), dbus_interface=PLAYER)
    player.Seek(dbus.Int64(5_000_000), dbus_interface=PLAYER)
    wait_for(lambda: position() >= 34_000_000, "Seek did not change the position")
    assert position() < 60_000_000, "Navify used the position of an old track."
    for volume in (0.25, float("nan")):
        player.Set(PLAYER, "Volume", dbus.Double(volume, variant_level=1), dbus_interface=PROPERTIES)
    settle()
    wait_for(lambda: abs(media_property(player, "Volume") - 0.25) < 0.001, "the media volume did not change")
    settle()
    toggle(lambda: player.Play(dbus_interface=PLAYER), "Playing")
    toggle(lambda: player.Pause(dbus_interface=PLAYER), "Paused")

    assert media_property(player, "CanGoNext")
    Notes.titles.clear()
    for _ in range(3):
        bus.call_async(player.bus_name, player.object_path, PLAYER, "Next", "", (), None, None)
    bus.flush()
    wait("s4", "stream")
    for _ in range(3):
        settle()
    assert len(Notes.titles) < 3 and Notes.titles[-1] == "Song 4", Notes.titles
    assert bus.notes.body == "&lt;A&gt; &amp; B", bus.notes.body
    Notes.markup = "actions"
    player.Previous(dbus_interface=PLAYER)
    wait("s3", "stream")
    settle()
    assert bus.notes.body == "<A> & B", bus.notes.body
    player.Next(dbus_interface=PLAYER)
    settle()
    assert not media_property(player, "CanGoNext")
    changes.remove()
    select(5)
    wait_for_exit()


def prepare_show():
    server.queue["entry"] = [dict(id=f"s{i}", title=f"Song {i}", duration=120) for i in range(60)]
    settings["notify"] = False


def case_show():
    global win
    page = "1272x640+8+64"
    wait("newest0")
    xdo("key", "alt+shift+q", "sleep", 0.5)
    for left, steps in [(700, 14), (1100, 16)]:
        xdo("mousemove", left, 540, "click", "--repeat", steps, "--delay", 55, 5)
    xdo(*PARK)
    wait("random0")
    wait("s20")
    shown = pixels(page)
    x11 = ctypes.CDLL("libX11.so.6")
    x11.XOpenDisplay.restype = ctypes.c_void_p
    display = ctypes.c_void_p(x11.XOpenDisplay(None))
    names = [b"_NET_WM_STATE", b"_NET_WM_STATE_MAXIMIZED_HORZ", b"_NET_WM_STATE_MAXIMIZED_VERT"]
    state, *maximized = [x11.XInternAtom(display, n, 0) for n in names]
    x11.XSelectInput(display, x11.XDefaultRootWindow(display), 1 << 19)
    atoms = (ctypes.c_long * 2)(*maximized)
    x11.XChangeProperty(display, int(win), state, 4, 32, 0, atoms, 2)
    x11.XSync(display, 0)
    icon = bus.get_object(f"{TRAY_ICON}-{app.pid}-1", "/StatusNotifierItem", introspect=False)
    threads = []
    for _ in range(2):
        xdo("mousemove", 1100, 400, "sleep", 0.2, "key", "ctrl+w", "sleep", 0.5, *PARK)
        icon.Activate(1, 1, dbus_interface=TRAY_ICON)
        old, win = win, find_window(app)
        assert win != old, "The window did not close."
        xdo("windowfocus", "--sync", win)
        wait_pixels(page, shown)
        names = [p.read_text() for p in Path(f"/proc/{app.pid}/task").glob("*/comm")]
        threads.append(names.count("navify\n"))
    assert threads[0] == threads[1], f"Each new window keeps one more thread: {threads}"
    event, messages = (ctypes.c_long * 24)(), []
    while x11.XPending(display):
        x11.XNextEvent(display, event)
        messages.append((event[0] & 0xFFFFFFFF, event[5], event[7], *event[8:10]))
    assert messages.count((33, state, 1, *maximized)) == 1, "The window is not maximized again."
    xdo("mousemove", 312, 400, "sleep", 0.2, "mousedown", 1, "sleep", 0.2, "mousemove", 330, 400,
        "sleep", 0.2, "mouseup", 1, "mousemove", 360, 400, "mousemove", 370, 400, "sleep", 0.3)
    bus.release_name(TRAY_WATCHER)
    xdo("sleep", 0.3)
    quit_app()
    panels = json.loads(config.read_text())["settings"]["panels"]
    assert panels[0] > 300 and panels[1] == 320, panels


def prepare_sound():
    for key, gain, rate, length in [("x", 20, 48000, 15), ("y", 30, 44100, 12), ("z", 40, 44100, 20)]:
        pcm = array("f", bytes(8 * rate * length))
        pcm[::2] = array("f", [(i + 1) / 2**23 for i in range(rate * length)])
        pcm[1::2] = array("f", [gain / 100]) * (rate * length)
        sounds[key] = wav_header(3, rate, 32, len(pcm) * 4) + pcm.tobytes()
        server.queue["entry"].append(dict(id=key, title=key, duration=length, suffix="wav", samplingRate=rate))
    server.queue.update(current="x", position=0)
    settings["tray"] = False
    faults["cut", "z"] = 1_500_000
    pace = Path(tmp) / "pace.py"
    pace.write_text(PACE)
    alsa = Path(tmp) / "alsa.conf"
    alsa.write_text(f'''pcm.null {{ type null }}
pcm.!default {{ type file slave.pcm "null" file "| {sys.executable} {pace}" format "raw" }}''')
    env["ALSA_CONFIG_PATH"] = str(alsa)


def heard():
    """Gives the start of the sound and the [song, start, end] spans of each output file."""
    files = []
    for path in sorted(Path(tmp).glob("*.raw")):
        body = path.read_bytes()
        pcm, lead, spans = array("f", body[:len(body) // 8 * 8]), None, []
        for i in range(0, len(pcm) - 128, 960):
            a, b, c, d = pcm[i], pcm[i + 1], pcm[i + 126], pcm[i + 127]
            if not b or not d or a / b >= c / d:
                continue
            lead = i / 96000 if lead is None else lead
            gain = round(6300 / (c / d - a / b) / 2**23)
            song = "xyz"[gain // 10 - 2] if gain in (20, 30, 40) else "?"
            at = a / b * gain / 100 * 2**23 / (48000 if song == "x" else 44100)
            if spans and spans[-1][0] == song and 0 < at - spans[-1][2] < 0.02:
                spans[-1][2] = at
            else:
                spans.append([song, at, at])
        files.append((lead, spans))
    return files


def case_sound():
    player = media_player()

    def wait_heard(song, second):
        def reached():
            return any(k == song and end >= second for _, spans in heard()[-1:] for k, _, end in spans[-1:])

        wait_for(reached, lambda: (song, second, heard()), 15, 0.02)
        return heard()

    def seek(second):
        track = dbus.ObjectPath(str(media_property(player, "Metadata")["mpris:trackid"]))
        player.SetPosition(track, dbus.Int64(second * 1e6), dbus_interface=PLAYER)

    xdo("key", "space")
    song, start, _ = wait_heard("x", 1)[0][1][0]
    assert song == "x" and start < 0.02
    xdo("key", "--delay", 30, "shift+Right", "shift+Right", "shift+Left", "shift+Right")
    wait_heard("x", 11.5)
    xdo("key", "ctrl+Right")
    wait_heard("y", 1)
    for _ in range(2):
        xdo("key", "space", "sleep", 0.3, "key", "space", "sleep", 0.8)
    seek(11.2)
    xdo("sleep", 0.4, "key", "space", "sleep", 0.3, "key", "space")
    spans = [span for _, file in wait_heard("z", 1) for span in file]
    (*_, end), (song, start, _) = spans[-2:]
    assert end > 11.98 and start < 0.02, f"The end of a song is lost: {spans}"
    assert all(lead < 0.3 for lead, _ in heard()[1:]), f"The output starts late: {heard()}"

    wait_heard("z", 5)
    xdo("key", "ctrl+r")
    seek(18.5)
    wait_heard("z", 19.2)
    press("ctrl+r", pause=1.5)
    (*_, end), (song, start, _) = heard()[-1][1][-2:]
    assert song == "z" and start < 0.02 and end > 19.98, f"The old next song plays: {heard()}"
    faults["stall", "z"] = 17 * 352800
    seek(18)
    time.sleep(0.5)
    seek(2)
    wait_heard("z", 3)

    faults["plain"] = True
    xdo("key", "ctrl+Left", "sleep", 0.5, "key", "ctrl+Left", "sleep", 0.8, "key", "ctrl+Left")
    wait_heard("x", 0.5)
    seek(4)
    time.sleep(0.1)
    seek(8)
    wait_heard("x", 8.5)
    opens.clear()
    xdo("key", "space", "sleep", 0.5, "key", "space")
    wait_heard("x", 10)
    assert len(opens) == 1, f"A resume opens the stream again: {opens}"
    for path in Path(tmp).glob("*.raw"):
        body = path.read_bytes()
        runs = [(k, len(list(v))) for k, v in groupby(array("f", body[:len(body) // 4 * 4])[1::96], bool)]
        starts = [n for (_, gap), (k, n) in pairwise(runs[:-1]) if k and gap > 40]
        assert all(n >= 45 for n in starts), f"The sound stops immediately after its start: {runs}"
    quit_app()


def save_config(servers):
    config.write_text(json.dumps(dict(servers=servers, active="local", settings=settings)))


def prepare(case):
    server.case = case
    server.queue = dict(entry=[])
    for gate in (refresh, complete, loading, audio, accept, replied):
        gate.clear()
    restore.set()
    for seen in (requests, saves, writes, edits, removals, covers, pages, lists):
        seen.clear()
    lists["mix"] = dict(name="Mix", public=False)
    extensions[:] = ["songLyrics"]
    first_run = case in ("cold", "warm")
    if not first_run:
        refresh.set()
        folder = str(Path(tmp) / case)
        env.update(XDG_CACHE_HOME=folder, XDG_DATA_HOME=folder,
                   DBUS_SESSION_BUS_ADDRESS=os.environ["DBUS_SESSION_BUS_ADDRESS"])
        settings.update(lyrics_align=0, smooth=False, zoom=1.0)
        server_config.update(user="test user", ext=extensions, native=False, jwt="old")
    globals().get(f"prepare_{case.split()[0]}", lambda: None)()
    if not first_run:
        other = dict(id="other", name="Other", url=server_config["url"], user="other")
        save_config([server_config, other])


if len(sys.argv) == 2:
    os.environ.pop("WAYLAND_DISPLAY", None)
    os.environ.pop("WAYLAND_SOCKET", None)
    os.execvp("dbus-run-session", ["dbus-run-session", "--", "xvfb-run", "-a", "-s",
              "-screen 0 1440x900x24", sys.executable, __file__, sys.argv[1], "xvfb"])
if len(sys.argv) != 3 or sys.argv[2] != "xvfb":
    sys.exit(__doc__)

DBusGMainLoop(set_as_default=True)
with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Library) as server:
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        config = Path(tmp) / "navify/config.json"
        config.parent.mkdir()
        settings = dict(queue_sync=True, scrobble=False, banners=False, smooth=False)
        server_config = dict(id="local", url=f"http://127.0.0.1:{server.server_port}", ext=["songLyrics"])
        save_config([server_config])
        env = {k: v for k, v in os.environ.items() if not k.startswith(("NAVIFY", "NAVIDROME"))}
        env.update(XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp, XDG_DATA_HOME=tmp,
                   ICED_BACKEND="tiny-skia", ALSA_CONFIG_PATH=str(root / "crates/audio/tests/null.conf"))
        bus = dbus.SessionBus()
        for case in ("cold", "warm", "get", "post", "index", "keys", "clear", "move", "shuffle", "stale",
                     "late", "hover", "library", "lyrics", "redraw 1.0", "redraw 1.1", "native", "expired",
                     "tray", "show", "sound"):
            prepare(case)
            with tempfile.TemporaryFile() as log, sp.Popen([sys.argv[1]], env=env, stderr=log) as app:
                try:
                    desktop(app, case)
                except BaseException:
                    log.seek(0)
                    print(log.read().decode(errors="replace")[-3000:], file=sys.stderr)
                    raise
                finally:
                    for gate in (refresh, complete, audio, restore, accept):
                        gate.set()
                    if app.poll() is None:
                        app.kill()
                log.seek(0)
                errors = log.read().decode(errors="replace")
                assert "panicked at" not in errors, errors
    finally:
        reject.set()
        server.shutdown()
        thread.join()
