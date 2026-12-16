"""Run with /usr/bin/python3 tests/desktop.py target/debug/navify on Linux."""

import ctypes
import json
import os
import shutil
import struct
import signal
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

root = Path(__file__).resolve().parents[1]
art = (root / "assets/icons/hicolor/32x32/apps/navify.png").read_bytes()
chunk = lambda k, d: len(d).to_bytes(4) + k + d + zlib.crc32(k + d).to_bytes(4)
photo = chunk(b"IHDR", bytes([0, 0, 0, 100, 0, 0, 0, 100, 8, 2, 0, 0, 0]))
photo = b"\x89PNG\r\n\x1a\n" + photo + chunk(b"IDAT", zlib.compress((b"\0" + b"\xc8\x28\x28" * 100) * 100)) + chunk(b"IEND", b"")
requests = []
reject = threading.Event()
refresh = threading.Event()
complete = threading.Event()
loading = threading.Event()
audio = threading.Event()
restore = threading.Event()
accept = threading.Event()
saves = []
edits = []
favorites = [dict(id=f"fav{i}", title=f"Favorite {i}", duration=60, starred="2025-01-01")
             for i in range(3)]
mix = favorites.copy()
removals = []
lists = {}
covers = []
extensions = ["songLyrics"]
restored = ["a+b", "c &d", "a+b"]
writes = []
pages = []
songs = {}
faults = {}
opens = []
replied = threading.Event()
total = 5003
PACE = '''import os, sys, time
at = time.monotonic()
with open(f"{sys.argv[0]}-{time.monotonic_ns():020}.raw", "wb", 0) as f:
    while data := os.read(0, 3840):
        f.write(data)
        at = max(at + len(data) / 384000, time.monotonic())
        time.sleep(max(0, at - time.monotonic()))
'''
smart_rules = {
    "limit": 0,
    "random": False,
    "all": [{"is": {"id": "a"}}, {"isNot": {"albumId": "b"}}, {"is": {"genre": None}}],
}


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
    def log_message(self, *args):
        pass

    def do_POST(self):
        self.do_GET()

    def do_GET(self):
        delayed = False
        if self.server.case == "sound" and "/stream" in self.path:
            return self.sound()
        url = urlsplit(self.path)
        method = url.path.split("/")[-1]
        encoded = self.headers.get("Content-Type") == "application/x-www-form-urlencoded"
        if self.command == "POST":
            query = self.rfile.read(int(self.headers["Content-Length"])).decode()
        else:
            query = url.query
        args = parse_qs(query, keep_blank_values=method == "savePlayQueue")
        q = {k: v[0] for k, v in args.items()}
        key = q.get("id", q.get("query", q.get("artist")))
        requests.append((method, key))
        if method in ("star", "unstar") and self.server.case == "hover":
            accept.wait(15)
            edits.append((method, {k: v for k, v in args.items() if k in ("id", "albumId", "artistId")}))
        data = {"status": "ok"}
        native = None
        if url.path.startswith("/api/"):
            if self.server.case == "expired":
                with suppress(BrokenPipeError, ConnectionResetError):
                    self.send_error(401)
                return
            native = []
            if method == "playlist":
                native = [dict(id="mix", name="Mix", songCount=3, rules=smart_rules)]
            elif method == "album" and "starred" not in q:
                native = [dict(id=f"recent{i}", name=f"Album {i}") for i in range(12)]
        elif method == "getOpenSubsonicExtensions":
            data["openSubsonicExtensions"] = [dict(name=k, versions=[1]) for k in extensions]
        elif method in ("getPlayQueue", "getPlayQueueByIndex"):
            restore.wait(15)
            data[method.removeprefix("getP").replace("lay", "play", 1)] = self.server.queue
        elif method == "savePlayQueueByIndex":
            writes.append((q["currentIndex"], q["position"], args["id"]))
        elif method == "savePlayQueue":
            saves.append((q["current"], args.get("id", [])))
            writes.append((self.command, url.path, bool(url.query), encoded,
                           args.get("u"), args.get("current"), args.get("position"), args.get("id", [])))
        elif method == "getInternetRadioStations":
            stream = f"http://127.0.0.1:{self.server.server_port}/local-radio"
            stations = [dict(id="fm", name="Local FM", streamUrl=stream)]
            data["internetRadioStations"] = {"internetRadioStation": stations}
        elif method == "search3" and "songOffset" in q and not q.get("query"):
            start, size = int(q["songOffset"]), int(q["songCount"])
            if size > 100:
                pages.append(start)
                delayed = True
                loading.set()
                complete.wait(15)
            end = min(start + min(size, 1700), total)
            songs = [dict(id=f"s{i}", title=f"Track {i}", duration=120) for i in range(start, end)]
            data["searchResult3"] = {"song": songs}
        elif method == "search3" and self.server.case == "library":
            data["searchResult3"] = {"song": [dict(id=f"s{i}", title=f"Track {i}") for i in range(20)]}
        elif method == "local-radio" or method == "stream" and ((key or "").startswith("s") or key in restored):
            if method == "local-radio":
                self.send_response(200)
                self.send_header("Content-Type", "audio/mpeg")
                self.send_header("Content-Length", "8000000")
                self.end_headers()
            elif self.server.case == "tray":
                self.send_response(200)
                self.send_header("Content-Type", "audio/wav")
                self.send_header("Content-Length", "23040044")
                self.end_headers()
                sizes = (23040036, b"WAVEfmt ", 16, 1, 2, 48000, 192000, 4, 16, b"data", 23040000)
                with suppress(BrokenPipeError):
                    self.wfile.write(struct.pack("<4sI8sIHHIIHH4sI", b"RIFF", *sizes) + bytes(576000))
            audio.wait(60)
            self.close_connection = True
            return
        elif method == "getPlaylists":
            rules = smart_rules if self.server.case == "keys" else None
            data["playlists"] = {"playlist": [dict(id=k, songCount=0, rules=rules, **v) for k, v in lists.items()]}
        elif method == "createPlaylist":
            lists["new"] = dict(name=q["name"], public=False)
            data["playlist"] = dict(id="new", name=q["name"])
        elif method == "deletePlaylist":
            del lists[key]
        elif method == "getScanStatus":
            data["scanStatus"] = dict(scanning=False, lastScan="2026")
        elif method == "getPlaylist":
            entry = mix[1:] if self.server.case == "stale" else mix.copy()
            data["playlist"] = dict(id=key, name=lists[key]["name"], songCount=3, duration=180, entry=entry)
            if self.server.case in ("native", "stale"):
                refresh.wait(15)
        elif method == "updatePlaylist":
            if "name" in q:
                lists[q["playlistId"]] = dict(name=q["name"], public=q["public"] == "true")
            if "songIdToAdd" in args:
                edits.append((q["playlistId"], args["songIdToAdd"]))
            removals.extend(args.get("songIndexToRemove", []))
        elif method == "getAlbumList2":
            if self.server.case == "expired":
                refresh.wait(10)
            start, size = int(q["offset"]), int(q["size"])
            shelf = size == 12 and not start
            tag = q["type"] if shelf else "grid"
            end = 12 if shelf else min(31, start + min(7, size))
            data["albumList2"] = {"album": [
                {"id": f"{tag}{i}", "name": f"Album {i}"} for i in range(start, end)
            ]}
        elif method == "getLyricsBySongId" and self.server.case == "lyrics":
            lines = [dict(value="\u05e9\u05dc\u05d5\u05dd"), dict(value="Hello")]
            data["lyricsList"] = {"structuredLyrics": [dict(synced=False, lang="he", line=lines)]}
        elif method == "getArtists":
            rows = [{"id": f"a{i}", "name": f"Artist {i}"} for i in range(130)]
            data["artists"] = {"index": [{"artist": rows}]}
        elif method == "getArtist":
            data["artist"] = {"id": key, "name": f"Artist {key[1:]}"}
        elif method == "getAlbum":
            data["album"] = {"id": key, "name": "Record", "coverArt": "detail"}
        elif method == "getStarred2":
            data["starred2"] = {"song": favorites.copy()}
            if self.server.case == "hover":
                data["starred2"] = {"song": [dict(id="recent0", title="Same song ID", starred="2025-01-01")]}
            refresh.wait(10)
        elif method == "unstar" and self.server.case != "hover":
            if not reject.is_set():
                reject.wait(10)
                self.send_error(500)
                return
            favorites[:] = [s for s in favorites if s["id"] != key]
        image = method == "getCoverArt"
        if image:
            covers.append((key, q.get("size")))
        picture = photo if self.server.case.startswith("redraw") else art
        body = picture if image else json.dumps({"subsonic-response": data} if native is None else native).encode()
        self.send_response(200)
        self.send_header("Content-Type", "image/png" if image else "application/json")
        self.send_header("Content-Length", str(len(body)))
        if native is not None:
            self.send_header("X-Total-Count", str(len(native)))
            self.send_header("x-nd-authorization", "new")
        try:
            self.end_headers()
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            quiet = self.server.case in ("expired", "native")
            if not quiet and (not delayed or self.server.case not in ("clear", "move")):
                raise
        finally:
            if delayed:
                replied.set()

    def sound(self):
        q = parse_qs(urlsplit(self.path).query)
        key = q["id"][0]
        body = songs[key]
        if "plain" in faults:
            opens.append((key, int(q.get("timeOffset", [0])[0])))
            time.sleep(0.4)
            self.send_response(200)
            with suppress(BrokenPipeError, ConnectionResetError):
                self.end_headers()
                body = body[:44] + body[44 + opens[-1][1] * 8 * int.from_bytes(body[24:28], "little"):]
                self.wfile.write(body[:18500])
                time.sleep(0.3)
                self.wfile.write(body[18500:])
            return
        start, _, end = self.headers.get("Range", "bytes=0-")[6:].partition("-")
        start, end = (int(start), int(end or len(body)) + 1) if start else (len(body) - int(end), len(body))
        end = min(end, len(body))
        time.sleep(0.1)
        if start >= faults.get(("stall", key), len(body)):
            audio.wait(60)
        self.send_response(206)
        self.send_header("Content-Type", "audio/wav")
        self.send_header("Content-Range", f"bytes {start}-{end - 1}/{len(body)}")
        self.send_header("Content-Length", str(end - start))
        cut = faults.get(("cut", key), end)
        if start < cut < end:
            end = faults.pop(("cut", key))
            self.close_connection = True
        with suppress(BrokenPipeError, ConnectionResetError):
            self.end_headers()
            self.wfile.write(body[start:end])


def sound(app, x):
    def heard():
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

    def position(song, second):
        until = time.monotonic() + 15
        while not any(k == song and b >= second for _, f in heard()[-1:] for k, _, b in f[-1:]):
            assert app.poll() is None and time.monotonic() < until, (song, second, heard())
            time.sleep(0.02)
        return heard()

    def seek(second):
        meta = player.Get(iface, "Metadata", dbus_interface="org.freedesktop.DBus.Properties")
        player.SetPosition(dbus.ObjectPath(str(meta["mpris:trackid"])), dbus.Int64(second * 1e6),
                           dbus_interface=iface)

    until = time.monotonic() + 5
    while not bus.name_has_owner("org.mpris.MediaPlayer2.navify"):
        assert time.monotonic() < until, "no MPRIS owner"
        time.sleep(0.05)
    iface = "org.mpris.MediaPlayer2.Player"
    player = bus.get_object("org.mpris.MediaPlayer2.navify", "/org/mpris/MediaPlayer2", introspect=False)
    x("key", "space")
    song, start, _ = position("x", 1)[0][1][0]
    assert song == "x" and start < 0.02
    x("key", "--delay", 30, "shift+Right", "shift+Right", "shift+Left", "shift+Right")
    position("x", 11.5)
    x("key", "ctrl+Right")
    position("y", 1)
    for _ in range(2):
        x("key", "space", "sleep", 0.3, "key", "space", "sleep", 0.8)
    seek(11.2)
    x("sleep", 0.4, "key", "space", "sleep", 0.3, "key", "space")
    spans = [s for _, f in position("z", 1) for s in f]
    (*_, end), (song, start, _) = spans[-2:]
    assert end > 11.98 and start < 0.02, f"The end of a song is lost: {spans}"
    assert all(lead < 0.3 for lead, _ in heard()[1:]), f"The output starts late: {heard()}"
    position("z", 5)
    x("key", "ctrl+r")
    seek(18.5)
    position("z", 19.2)
    x("key", "ctrl+r")
    time.sleep(1.5)
    (*_, end), (song, start, _) = heard()[-1][1][-2:]
    assert song == "z" and start < 0.02 and end > 19.98, f"The old next song plays: {heard()}"
    faults["stall", "z"] = 17 * 352800
    seek(18)
    time.sleep(0.5)
    seek(2)
    position("z", 3)
    faults["plain"] = True
    x("key", "ctrl+Left", "sleep", 0.5, "key", "ctrl+Left", "sleep", 0.8, "key", "ctrl+Left")
    position("x", 0.5)
    seek(4)
    time.sleep(0.1)
    seek(8)
    position("x", 8.5)
    opens.clear()
    x("key", "space", "sleep", 0.5, "key", "space")
    position("x", 10)
    assert len(opens) == 1, f"A resume opens the stream again: {opens}"
    for path in Path(tmp).glob("*.raw"):
        body = path.read_bytes()
        runs = [(k, len(list(v))) for k, v in groupby(array("f", body[:len(body) // 4 * 4])[1::96], bool)]
        starts = [n for (_, gap), (k, n) in pairwise(runs[:-1]) if k and gap > 40]
        assert all(n >= 45 for n in starts), f"The sound stops immediately after its start: {runs}"
    x("key", "ctrl+w")
    assert app.wait(timeout=10) == 0


def desktop(app, case):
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
        down = steps > 0
        x("mousemove", 1218, 540, "click", "--repeat", abs(steps), "--delay",
          55 if down else 20, 5 if down else 4, "mousemove", 5, 5)

    def pixels(area):
        return sp.check_output(["import", "-window", win, "-crop", area, "-depth", "8", "rgb:-"], timeout=5)

    def wait_pixels(area, expected):
        until = time.monotonic() + 5
        while pixels(area) != expected:
            assert time.monotonic() < until, f"The view did not return to its previous state: {area}"
            time.sleep(0.1)

    def play_partial():
        x("mousemove", 488, 605, "click", "--repeat", 2, "--delay", 90, 1, "mousemove", 5, 5)
        assert loading.wait(5)
        wait("s1", "stream")
        x("key", "space")
        wait("s0", "savePlayQueue")
        assert saves == [("s1", [f"s{i}" for i in range(100)])], saves

    win = x("search", "--sync", "--onlyvisible", "--pid", app.pid).splitlines()[0]
    x("windowfocus", "--sync", win)
    if case == "sound":
        return sound(app, x)
    if case == "tray":
        wait("s1", "stream")
        assert bus.request_name("org.kde.StatusNotifierWatcher") == 1
        until = time.monotonic() + 5
        while not bus.name_has_owner("org.mpris.MediaPlayer2.navify"):
            assert time.monotonic() < until, "no MPRIS owner"
            time.sleep(0.05)
        player = bus.get_object("org.mpris.MediaPlayer2.navify", "/org/mpris/MediaPlayer2",
                                introspect=False)
        while True:
            meta = player.Get("org.mpris.MediaPlayer2.Player", "Metadata",
                              dbus_interface="org.freedesktop.DBus.Properties")
            if meta.get("mpris:artUrl") == cover.as_uri():
                break
            assert time.monotonic() < until, meta
            time.sleep(0.05)
        assert ("getCoverArt", "s1") not in requests
        name = f"org.kde.StatusNotifierItem-{app.pid}-1"
        menu = bus.get_object(name, "/Menu", introspect=False)
        icon = bus.get_object(name, "/StatusNotifierItem", introspect=False)
        loop = GLib.MainLoop()
        states = []

        def changed(iface, props, invalid):
            if "PlaybackStatus" in props:
                states.append(str(props["PlaybackStatus"]))
                loop.quit()

        sub = bus.add_signal_receiver(changed, signal_name="PropertiesChanged",
                                      dbus_interface="org.freedesktop.DBus.Properties",
                                      path="/org/mpris/MediaPlayer2")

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
            return int(player.Get(iface, "Position", dbus_interface="org.freedesktop.DBus.Properties"))

        def select(i):
            menu.Event(dbus.Int32(i), "clicked", dbus.Int32(0, variant_level=1), dbus.UInt32(0),
                       dbus_interface="com.canonical.dbusmenu")

        iface = "org.mpris.MediaPlayer2.Player"
        moves = []
        bus.add_signal_receiver(lambda at: moves.append(int(at)), "Seeked", iface)
        toggle(lambda: select(2), "Playing")
        until = time.monotonic() + 5
        while position() < 1_000_000:
            assert time.monotonic() < until, "The position does not change during playback."
            time.sleep(0.05)
        toggle(lambda: x("keydown", "space", "sleep", 1, "keyup", "space"), "Paused")
        settle()
        assert states == ["Paused"], "A held key changes the playback more than one time."
        x("key", "shift+Right")
        settle()
        assert moves and moves[-1] == position() > 5_000_000, (moves, position())
        toggle(lambda: select(2), "Playing")
        x("key", "ctrl+w")
        wait("s1", "savePlayQueue")
        assert sp.run(["xdotool", "search", "--onlyvisible", "--pid", str(app.pid)],
                      stdout=sp.DEVNULL).returncode == 1
        assert app.poll() is None
        toggle(lambda: select(2), "Paused")
        wait("s1", "savePlayQueue", 2)
        toggle(lambda: icon.SecondaryActivate(1, 1, dbus_interface="org.kde.StatusNotifierItem"),
               "Playing")
        toggle(lambda: select(2), "Paused")
        track = dbus.ObjectPath(str(meta["mpris:trackid"]))
        player.SetPosition(track, dbus.Int64(30_000_000), dbus_interface=iface)
        until = time.monotonic() + 5
        while position() < 29_000_000:
            assert time.monotonic() < until, "SetPosition did not change the position"
            time.sleep(0.05)
        player.SetPosition(dbus.ObjectPath("/stale"), dbus.Int64(60_000_000), dbus_interface=iface)
        player.Seek(dbus.Int64(5_000_000), dbus_interface=iface)
        while position() < 34_000_000:
            assert time.monotonic() < until, "Seek did not change the position"
            time.sleep(0.05)
        assert position() < 60_000_000, "Navify used the position of an old track."
        for volume in (0.25, float("nan")):
            player.Set(iface, "Volume", dbus.Double(volume, variant_level=1),
                       dbus_interface="org.freedesktop.DBus.Properties")
        settle()
        while not abs(player.Get(iface, "Volume", dbus_interface="org.freedesktop.DBus.Properties") - 0.25) < 0.001:
            assert time.monotonic() < until, "the media volume did not change"
            time.sleep(0.05)
        settle()
        toggle(lambda: player.Play(dbus_interface=iface), "Playing")
        toggle(lambda: player.Pause(dbus_interface=iface), "Paused")
        assert player.Get(iface, "CanGoNext", dbus_interface="org.freedesktop.DBus.Properties")
        Notes.titles.clear()
        for _ in range(3):
            bus.call_async(player.bus_name, player.object_path, iface, "Next", "", (), None, None)
        bus.flush()
        wait("s4", "stream")
        for _ in range(3):
            settle()
        assert len(Notes.titles) < 3 and Notes.titles[-1] == "Song 4", Notes.titles
        assert bus.notes.body == "&lt;A&gt; &amp; B", bus.notes.body
        Notes.markup = "actions"
        player.Previous(dbus_interface=iface)
        wait("s3", "stream")
        settle()
        assert bus.notes.body == "<A> & B", bus.notes.body
        player.Next(dbus_interface=iface)
        settle()
        assert not player.Get(iface, "CanGoNext", dbus_interface="org.freedesktop.DBus.Properties")
        sub.remove()
        select(5)
        assert app.wait(timeout=10) == 0
        return
    if case == "show":
        wait("newest0")
        x("key", "alt+shift+q", "sleep", 0.5)
        for left, steps in [(700, 14), (1100, 16)]:
            x("mousemove", left, 540, "click", "--repeat", steps, "--delay", 55, 5)
        x("mousemove", 5, 5)
        wait("random0")
        wait("s20")
        shown = pixels("1272x640+8+64")
        x11 = ctypes.CDLL("libX11.so.6")
        x11.XOpenDisplay.restype = ctypes.c_void_p
        display = ctypes.c_void_p(x11.XOpenDisplay(None))
        names = [b"_NET_WM_STATE", b"_NET_WM_STATE_MAXIMIZED_HORZ", b"_NET_WM_STATE_MAXIMIZED_VERT"]
        state, *maximized = [x11.XInternAtom(display, n, 0) for n in names]
        x11.XSelectInput(display, x11.XDefaultRootWindow(display), 1 << 19)
        atoms = (ctypes.c_long * 2)(*maximized)
        x11.XChangeProperty(display, int(win), state, 4, 32, 0, atoms, 2)
        x11.XSync(display, 0)
        icon = bus.get_object(f"org.kde.StatusNotifierItem-{app.pid}-1", "/StatusNotifierItem",
                              introspect=False)
        threads = []
        for _ in range(2):
            x("mousemove", 1100, 400, "sleep", 0.2, "key", "ctrl+w", "sleep", 0.5, "mousemove", 5, 5)
            icon.Activate(1, 1, dbus_interface="org.kde.StatusNotifierItem")
            old = win
            win = x("search", "--sync", "--onlyvisible", "--pid", app.pid).splitlines()[0]
            assert win != old, "The window did not close."
            x("windowfocus", "--sync", win)
            wait_pixels("1272x640+8+64", shown)
            names = [p.read_text() for p in Path(f"/proc/{app.pid}/task").glob("*/comm")]
            threads.append(names.count("navify\n"))
        assert threads[0] == threads[1], f"Each new window keeps one more thread: {threads}"
        event, changes = (ctypes.c_long * 24)(), []
        while x11.XPending(display):
            x11.XNextEvent(display, event)
            changes.append((event[0] & 0xFFFFFFFF, event[5], event[7], *event[8:10]))
        assert changes.count((33, state, 1, *maximized)) == 1, "The window is not maximized again."
        x("mousemove", 312, 400, "sleep", 0.2, "mousedown", 1, "sleep", 0.2, "mousemove", 330, 400,
          "sleep", 0.2, "mouseup", 1, "mousemove", 360, 400, "mousemove", 370, 400, "sleep", 0.3)
        bus.release_name("org.kde.StatusNotifierWatcher")
        x("sleep", 0.3, "key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        panels = json.loads(config.read_text())["settings"]["panels"]
        assert panels[0] > 300 and panels[1] == 320, panels
        return
    if case in ("clear", "move", "shuffle"):
        wait(None, "getStarred2")
        wait("newest0")
        click(140, 308)
        wait("s1")
        play_partial()
        if case == "shuffle":
            x("key", "ctrl+s", "key", "alt+shift+q", "sleep", 0.45)
            x("mousemove", 1060, 308, "click", 3, "sleep", 0.3)
            complete.set()
            assert replied.wait(5)
            time.sleep(0.5)
            x("mousemove", 915, 380, "click", 1)
            until = time.monotonic() + 10
            while len(saves) < 2:
                assert time.monotonic() < until, "The queue is not saved after the removal."
                time.sleep(0.05)
            gone = {f"s{i}" for i in range(total)} - set(saves[-1][1])
            assert len(saves[-1][1]) == total - 1 and int(gone.pop()[1:]) < 100, saves[-1]
            x("key", "ctrl+w")
            assert app.wait(timeout=10) == 0
            return
        x("key", "alt+shift+q", "sleep", 0.45)
        if case == "clear":
            click(1211, 257)
            expected = ([""], ["0"], [])
        else:
            third = pixels("95x30+1028+356")
            assert third != pixels("95x30+1028+292")
            x("mousemove", 1060, 308, "mousedown", 1, "sleep", 0.2, "mousemove", 1060, 340,
              "sleep", 0.1, "mousemove", 1060, 372, "sleep", 0.1, "mousemove", 1060, 404,
              "sleep", 0.1, "mousemove", 1060, 436, "sleep", 0.2, "mouseup", 1, "sleep", 0.3,
              "mousemove", 5, 5, "sleep", 0.3)
            wait_pixels("95x30+1028+292", third)
            assert len(set(pixels("1x400+966+240"))) == 1, "A row is lit without the pointer."
            ids = [f"s{i}" for i in range(100)]
            ids.insert(4, ids.pop(2))
            expected = (["s1"], writes[0][6], ids)
        complete.set()
        assert replied.wait(5)
        time.sleep(0.55)
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        assert pages == [0], (case, pages)
        assert len(writes) == 2 and writes[-1][5:] == expected, writes
        return
    if case == "hover":
        wait("recent0")
        x("mousemove", 5, 5, "sleep", 0.25)
        x("mousemove", 872, 109, "sleep", 0.04, "mousemove", 5, 5)
        time.sleep(0.35)
        assert ("getAlbum", "recent0") not in requests, requests
        x("mousemove", 872, 109)
        wait("recent0", "getAlbum")
        x("mousemove", 140, 500)
        wait("mix", "getPlaylist")
        x("mousemove", 645, 107, "sleep", 0.4)
        click(645, 107)
        assert requests.count(("getPlaylist", "mix")) == 1, requests
        assert requests.count(("getAlbum", "recent0")) == 1, requests
        x("key", "alt+Left", "sleep", 0.35)
        click(870, 109)
        wait("detail")
        click(490, 421)
        wait(None, "star")
        click(490, 421)
        time.sleep(0.5)
        assert ("unstar", None) not in requests, "The changes of one album overlap."
        accept.set()
        wait(None, "unstar")
        assert edits == [(m, {"albumId": ["recent0"]}) for m in ("star", "unstar")], edits
        assert not writes
        x("mousemove", 5, 5)
        private.terminate()
        private.wait()
        x("sleep", 0.3, "key", "ctrl+Down", "sleep", 0.4)
        area = "760x44+260+653"
        message = pixels(area)
        x("sleep", 5.5)
        assert pixels(area) != message, "The message about the media controls stays."
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        return
    if case == "native":
        wait("recent0")
        click(140, 500)
        wait("mix", "getPlaylist")
        rows = bytes(1)
        until = time.monotonic() + 5
        while max(now := pixels("700x163+355+521")) < 250 or now != rows:
            assert time.monotonic() < until, "The app did not show the playlist."
            rows = now
            time.sleep(0.1)
        refresh.clear()
        complete.set()
        wait(None, "search3", 5)
        time.sleep(0.5)
        assert pixels("700x163+355+521") == rows, "The library index cleared the playlist."
        refresh.set()
        click(1245, 31)
        click(1000, 248)
        wait(None, "getStarred2", 2)
        until = time.monotonic() + 5
        while (saved := json.loads(config.read_text()))["active"] != "other":
            assert time.monotonic() < until, saved
            time.sleep(0.02)
        assert saved["servers"][0]["jwt"] == "new", "The switch to a different server lost the new session token."
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        return
    if case == "expired":
        wait(None, "getAlbumList2")
        area = "880x30+340+500"
        home = pixels(area)
        refresh.set()
        wait(None, "getStarred2")
        assert pixels(area) == home, "The expired session cleared the home page."
        assert ("getCoverArt", "recent0") in requests, "The app did not replace a damaged cover."
        complete.set()
        assert replied.wait(5)
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        return
    if case == "keys":
        wait(None, "getStarred2")
        assert bus.name_has_owner(f"org.mpris.MediaPlayer2.navify.instance{app.pid}")
        bus.release_name("org.mpris.MediaPlayer2.navify")
        x("mousemove", 5, 5, "key", "ctrl+comma")
        wait(None, "getGenres")
        x("key", "ctrl+f", "sleep", 0.3, "type", "--delay", 35, "shuffle")
        time.sleep(0.4)
        area = "840x130+350+162"
        controls = "198x40+541+722"
        normal = pixels(controls)
        filtered = pixels(area)
        x("mousemove", 1151, 223, "click", 1, "mousemove", 5, 5, "sleep", 0.25, "key", "Escape")
        time.sleep(0.3)
        wait_pixels(area, filtered)
        click(1151, 223)
        assert pixels(area) != filtered
        x("key", "Tab")
        wait_pixels(area, filtered)
        x("key", "ctrl+s")
        time.sleep(0.3)
        assert pixels(controls) != normal
        click(1151, 223)
        x("key", "Num_Lock", "key", "Num_Lock", "key", "ctrl+r")
        time.sleep(0.3)
        assert pixels(area) != filtered
        x("key", "ctrl+r")
        wait_pixels(controls, normal)
        x("key", "ctrl+s", "sleep", 0.25)
        assert pixels(controls) == normal
        x("key", "ctrl+slash", "sleep", 0.35)
        dialog = "450x390+410+144"
        shown = pixels(dialog)
        x("key", "ctrl+n", "key", "alt+Left", "sleep", 0.25)
        assert pixels(dialog) == shown
        assert not any(m == "createPlaylist" for m, _ in requests)
        x("key", "ctrl+slash", "sleep", 0.25)
        assert pixels(dialog) != shown
        x("key", "ctrl+f", "key", "ctrl+a", "type", "{}")
        x("key", "ctrl+a", "key", "ctrl+c", "type", "--delay", 35, "clipboard")
        time.sleep(0.4)
        click(1151, 223)
        files = Path(env["XDG_CACHE_HOME"]) / "navify/covers/local"

        def write():
            with suppress(FileNotFoundError):
                for i in range(100_000):
                    (files / f"new{i}").write_bytes(art)
                    time.sleep(0.0005)

        download = threading.Thread(target=write, daemon=True)
        download.start()
        x("key", "ctrl+f", "key", "ctrl+a", "type", "--delay", 35, "cover cache")
        time.sleep(0.4)
        click(1151, 223)
        download.join(5)
        assert not files.exists(), "The app did not clear the cover cache."
        x("key", "ctrl+f", "key", "ctrl+a", "type", "--delay", 35, "shuffle")
        time.sleep(0.4)
        click(1151, 223)
        click(399, 31)
        sp.check_call(["setxkbmap", "ru"])
        x("sleep", 0.3, "key", "ctrl+45", "sleep", 0.35)
        sp.check_call(["setxkbmap", "us"])
        x("sleep", 0.3, "type", "--delay", 20, "needle")
        wait("needle", "search3")
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        cache = Path(env["XDG_CACHE_HOME"]) / "navify/data"
        saved = json.loads(zlib.decompress(cache.read_bytes(), -15))["data"]
        rules = saved["lib"]["playlists"][0]["rules"]
        assert rules == smart_rules, rules
        assert json.loads(config.read_text())["settings"]["keys"] == {"shuffle": "C+R", "repeat": ""}
        return
    if case == "late":
        wait(None, "getStarred2")
        x("key", "ctrl+n")
        wait(None, "createPlaylist")
        x("mousemove", 140, 565, "click", 3, "sleep", 0.3)
        click(220, 451)
        wait(None, "updatePlaylist")
        x("mousemove", 140, 500, "click", 3, "sleep", 0.3)
        click(204, 305)
        x("key", "Return")
        wait("mix", "deletePlaylist")
        refresh.set()
        wait(None, "getPlaylists", 2)
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        cache = Path(env["XDG_CACHE_HOME"]) / "navify/data"
        saved = json.loads(zlib.decompress(cache.read_bytes(), -15))["data"]["lib"]["playlists"]
        assert [(p["id"], p.get("public")) for p in saved] == [("new", True)], saved
        return
    if case == "stale":
        wait(None, "getStarred2")
        click(140, 500)
        wait("mix", "getPlaylist")
        click(480, 592)
        x("key", "Delete", "sleep", 0.5)
        refresh.set()
        time.sleep(1)
        assert not removals, "The app removed a song that the user did not select."
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        return
    if case == "index":
        wait("a+b", "stream")
        x("key", "shift+Left", "key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        assert writes == [("2", "1233", restored)], writes
        return
    if case == "library":
        wait(None, "getStarred2")
        wait("mix")
        rows = "180x400+84+230"
        top = pixels(rows)
        x("mousemove", 140, 500, "click", "--repeat", 40, "--delay", 20, 5, "mousemove", 5, 5)
        wait("p39")
        low = pixels(rows)
        assert low != top
        click(40, 190)
        assert pixels(rows) == low, "The search field moved the library list."
        x("type", "List")
        time.sleep(0.4)
        found = pixels(rows)
        x("mousemove", 140, 500, "click", "--repeat", 40, "--delay", 20, 4, "mousemove", 5, 5)
        wait_pixels(rows, found)
        page = pixels("300x60+320+60")
        for keys in ("ctrl+comma", "alt+shift+h"):
            x("key", keys, "sleep", 0.5)
            assert pixels(rows) == found, f"{keys} changed the text of the search field."
            assert pixels("300x60+320+60") != page, f"{keys} did nothing in a text field."
            page = pixels("300x60+320+60")
        click(40, 190)
        x("key", "ctrl+a", "BackSpace", "Escape")
        time.sleep(0.4)
        page = "800x500+400+190"
        known = requests.count(("search3", None))
        click(140, 308)
        wait(None, "search3", known + 1)
        top_page = pixels(page)
        x("mousemove", 1227, 120, "sleep", 0.2, "mousedown", 1, "sleep", 0.1, "mousemove", 1227, 250,
          "sleep", 0.1, "mousemove", 1227, 333, "sleep", 0.2)
        app.send_signal(signal.SIGSTOP)
        x("mousemove", 1227, 334, "mouseup", 1, "mousemove", 5, 5)
        app.send_signal(signal.SIGCONT)
        time.sleep(0.4)
        old = top_page
        while (new := pixels(page)) != old:
            old = new
            time.sleep(1)
        assert old != top_page, "The list moved after the release of the scroll bar."
        x("key", "alt+shift+h", "sleep", 0.5, "key", "alt+Left")
        wait_pixels(page, old)
        for tab in (None, 392):
            if tab:
                click(640, 37)
                x("type", "Track")
                time.sleep(0.5)
                click(tab, 100)
            x("mousemove", 700, 590, "click", 1, "mousemove", 5, 5, "key", "Down", "Down", "Down")
            time.sleep(0.4)
            row = pixels("1x50+346+659")
            assert min(row) == max(row) > 80, "The selected row is not fully in view."
            dots = "16x8+1168+678"
            assert len(set(pixels(dots))) == 1, "A row without the pointer shows its menu button."
            x("mousemove", 600, 684, "click", 3, "sleep", 0.2, "mousemove", 660, 600, "sleep", 0.4)
            assert len(set(pixels(dots))) > 1, "The row of the open menu does not show its buttons."
            x("key", "Escape", "sleep", 0.4)
            assert len(set(pixels(dots))) == 1, "The row of the closed menu shows its menu button."
        x("key", "ctrl+k", "sleep", 0.3, "type", "--delay", 35, "list 17")
        wait("list 17", "search3")
        assert ("getPlaylist", "p17") not in requests
        x("key", "Return")
        wait("p17", "getPlaylist")
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        return
    if case == "lyrics":
        wait("s1")
        click(1027, 756)
        wait("s1", "getLyricsBySongId")
        assert max(pixels("8x2+640+775")) < 200, "The progress bar of a song with no length is full."
        for y in (112, 170):
            line = pixels(f"60x40+1108+{y}")
            assert line.count(line[:3]) * 3 < len(line), f"The line at {y} is not at the right edge."
        page = "800x500+400+190"
        click(140, 308)
        wait("s3")
        time.sleep(0.5)
        old = pixels(page)
        x("key", "alt+shift+h", "sleep", 0.5)
        app.send_signal(signal.SIGSTOP)
        x("mousemove", 700, 400, "click", "--repeat", 3, 5, "key", "alt+Left", "mousemove", 5, 5)
        app.send_signal(signal.SIGCONT)
        time.sleep(1)
        assert pixels(page) == old, "The wheel scroll continued on the next page."
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        return
    if case.startswith("redraw"):
        wait(None, "getStarred2")
        wait("recent0")
        time.sleep(0.4)
        if case == "redraw 1.0":
            for left, top in ((565, 88), (356, 299)):
                corner, edge = pixels(f"1x1+{left}+{top}"), pixels(f"1x1+{left + 20}+{top}")
                assert corner != edge, f"The cover at {left}, {top} has no round corner."
        w, h = map(int, x("getwindowgeometry", "--shell", win).split("WIDTH=")[1].replace("HEIGHT=", "").split()[:2])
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
            x(*args)
            time.sleep(0.45)
            partial = pixels(f"{w}x{h}+0+0")
            x("windowsize", "--sync", win, w, h - 1, "sleep", 0.15, "windowsize", "--sync", win, w, h, "sleep", 0.45)
            full = pixels(f"{w}x{h}+0+0")
            blinks = 12 if {"ctrl+k", "Down", 330} & set(args) else 0
            while full != partial and blinks:
                blinks -= 1
                time.sleep(0.1)
                full = pixels(f"{w}x{h}+0+0")
            bad = [i // 3 for i in range(0, len(full), 3) if full[i:i + 3] != partial[i:i + 3]] if full != partial else []
            assert not bad, f"{case} step {step} {args}: {len(bad)} pixels are old, first {divmod(bad[0], w)}"
        ticks = lambda: sum(map(int, Path(f"/proc/{app.pid}/stat").read_text().split()[13:15]))
        x("key", "alt+shift+h", "mousemove", 5, 5, "sleep", 0.6)
        card = f"{w - 330}x{h - 250}+320+110"
        idle = pixels(card)
        x("mousemove", 400, 400, "sleep", 1)
        assert pixels(card) != idle
        start = ticks()
        time.sleep(1)
        assert ticks() - start <= 1, "The hover animation of a card does not stop."
        x("mousemove", 5, 5, "sleep", 0.6)
        assert pixels(card) == idle, "The card keeps its play button."
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        return
    if case in ("get", "post"):
        wait(None, "getOpenSubsonicExtensions")
        wait(None, "getPlayQueue")
        dot = "6x6+549+756"
        off = pixels(dot)
        x("key", "ctrl+s", "sleep", 0.3)
        on = pixels(dot)
        assert on != off
        restore.set()
        wait("c &d", "stream")
        assert pixels(dot) == on, "The restored queue stopped shuffle."
        assert not writes
        x("key", "shift+Left", "key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        post = case == "post"
        expected = "1233" if post else "1234"
        assert writes == [("POST" if post else "GET", "/rest/savePlayQueue", not post, post,
                           ["test user"], ["c &d"], [expected], restored)], writes
        return
    wait(None, "getStarred2")
    x("key", "alt+shift+s")
    time.sleep(0.5)
    assert requests.count(("getStarred2", None)) == 1, requests
    if case == "warm":
        reject.set()
        x("mousemove", 1092, 549, "sleep", 0.2, "click", 1, "mousemove", 5, 5)
        wait("fav2", "unstar")
        assert not favorites
        empty = pixels("300x48+375+525")
        refresh.set()
        wait(None, "getStarred2", 2)
        assert requests.count(("getStarred2", None)) == 2
        assert pixels("300x48+375+525") == empty, "A late refresh restored a removed song."
        x("windowsize", "--sync", win, 1000, 800)
        time.sleep(0.4)
        assert pixels("8x100+308+130") == bytes(8 * 100 * 3)
        assert pixels("8x100+80+130") != bytes(8 * 100 * 3)
        x("key", "alt+shift+q")
        time.sleep(0.4)
        assert pixels("8x100+80+130") == bytes(8 * 100 * 3)
        assert pixels("8x100+664+130") == bytes(8 * 100 * 3)
        assert pixels("8x100+308+130") != bytes(8 * 100 * 3)
        x("key", "alt+shift+q")
        x("windowsize", "--sync", win, 1280, 800)
        time.sleep(0.4)
        click(140, 308)
        wait("s1")
        wait("s0")
        assert ("s0", "128") in covers and ("s1", "128") in covers
        assert all(k for k, _ in covers), covers
        assert ("getCoverArt", "s99") not in requests
        play_partial()
        complete.set()
        wait("s0", "savePlayQueue", 2)
        assert saves[-1] == ("s1", [f"s{i}" for i in range(total)]), saves[-1][:1]
        click(488, 549)
        x("mousemove", 488, 605, "keydown", "shift", "click", 1, "keyup", "shift", "mousemove", 5, 5)
        time.sleep(0.25)
        x("mousemove", 488, 549, "click", 3)
        time.sleep(0.3)
        x("mousemove", 600, 700, "click", 1, "mousemove", 5, 5)
        time.sleep(0.25)
        x("key", "space", "sleep", 0.3, "key", "space")
        wait("s0", "savePlayQueue", 3)
        assert saves[-1] == ("s1", ["s0", "s1", "s0", "s1"] + [f"s{i}" for i in range(2, total)]), saves[-1]
        x("key", "Escape")
        time.sleep(0.2)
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
        x("key", "alt+shift+q")
        time.sleep(0.4)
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
        x("key", "alt+shift+q")
        time.sleep(0.3)
        x("key", "alt+shift+j")
        wait("s1", "getLyricsBySongId")
        x("key", "alt+shift+j")
        time.sleep(0.3)
        click(140, 437)
        wait(None, "getInternetRadioStations")
        click(480, 230)
        wait(None, "local-radio")
        x("key", "alt+shift+j")
        time.sleep(0.3)
        main = "400x180+336+124"
        before = pixels(main)
        click(1027, 756)
        assert pixels(main) != before
        x("key", "alt+Left")
        time.sleep(0.4)
        assert pixels(main) == before
        assert [k for m, k in requests if m == "getLyricsBySongId"] == ["s1"]
        x("key", "alt+shift+j")
        time.sleep(0.3)
        click(140, 308)
        wait("s1")
        streams = requests.count(("stream", "s0"))
        x("mousemove", 488, 549, "click", "--repeat", 2, "--delay", 90, 1, "mousemove", 5, 5)
        wait("s0", "stream", streams + 1)
        x("key", "ctrl+w")
        assert app.wait(timeout=10) == 0
        assert writes[-1][:4] == ("POST", "/rest/savePlayQueue", False, True), writes[-1]
        return
    refresh.set()
    wait("fav2")
    x("key", "alt+Left")
    time.sleep(0.5)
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
    unselected = pixels("300x163+375+521")
    x("key", "ctrl+a")
    time.sleep(0.3)
    x("mousemove", 480, 549, "click", 3)
    time.sleep(0.3)
    x("mousemove", 580, 581, "sleep", 0.4, "mousemove", 770, 581, "sleep", 0.3,
      "mousemove", 810, 660, "sleep", 0.3, "click", 1, "mousemove", 5, 5)
    wait(None, "updatePlaylist")
    assert edits == [("mix", ["fav0", "fav1", "fav2"])], edits
    x("key", "Escape")
    wait_pixels("300x163+375+521", unselected)
    for song, y in [("fav1", 605), ("fav2", 549)]:
        reject.clear()
        row = "300x163+375+521"
        liked = pixels(row)
        x("mousemove", 1092, y, "sleep", 0.2, "click", 1, "mousemove", 5, 5)
        wait(song, "unstar")
        assert pixels(row) != liked
        reject.set()
        wait_pixels(row, liked)
        if song == "fav1":
            for _ in range(2):
                x("mousemove", 1092, 549, "sleep", 0.2, "click", 1, "mousemove", 5, 5)
                time.sleep(0.25)
            assert [k for m, k in requests if m == "unstar"] == ["fav1", "fav0", "fav1"]
    x("key", "alt+shift+h")
    time.sleep(0.6)
    scroll(-40)
    time.sleep(0.4)
    click(664, 112)
    wait("mix", "getPlaylist")
    x("key", "ctrl+f")
    time.sleep(0.3)
    x("type", "--delay", 10, "absent")
    time.sleep(0.5)
    before = len(requests)
    click(369, 421)
    time.sleep(0.5)
    assert requests.count(("getPlaylist", "mix")) == 1, requests[-8:]
    assert not any(m == "stream" for m, _ in requests[before:]), requests[before:]
    x("key", "ctrl+f")
    time.sleep(0.2)
    x("key", "ctrl+a")
    x("type", "--delay", 10, "favorite 1")
    time.sleep(0.5)
    x("mousemove", 480, 599, "click", 3)
    time.sleep(0.3)
    x("mousemove", 600, 287, "click", 1, "mousemove", 5, 5)
    wait(None, "updatePlaylist", 2)
    assert removals == ["1"], removals
    x("key", "Escape")
    time.sleep(0.3)
    x("key", "ctrl+l")
    wait(None, "getGenres")
    x("type", "--delay", 10, "track")
    wait("track", "search3")
    x("key", "ctrl+a", "type", "--delay", 5, "other")
    x("key", "ctrl+a", "BackSpace")
    time.sleep(0.4)
    assert [q for m, q in requests if m == "search3"] == ["track"]
    x("key", "ctrl+k", "sleep", 0.3, "key", "Down", "key", "Return")
    wait("recent1", "getAlbum")
    x("key", "ctrl+w")
    assert app.wait(timeout=10) == 0
    assert not writes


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
        url = f"http://127.0.0.1:{server.server_port}"
        config = Path(tmp) / "navify/config.json"
        config.parent.mkdir()
        settings = dict(queue_sync=True, scrobble=False, banners=False, smooth=False)
        server_cfg = dict(id="local", url=url, ext=["songLyrics"])
        config.write_text(json.dumps(dict(servers=[server_cfg], active="local", settings=settings)))
        env = {k: v for k, v in os.environ.items() if not k.startswith(("NAVIFY", "NAVIDROME"))}
        env.update(XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp, XDG_DATA_HOME=tmp,
                   ICED_BACKEND="tiny-skia", ALSA_CONFIG_PATH=str(root / "crates/audio/tests/null.conf"))
        server.queue = dict(entry=[])
        bus = dbus.SessionBus()
        for case in ("cold", "warm", "get", "post", "index", "keys", "clear", "move", "shuffle", "stale",
                     "late", "hover", "library", "lyrics", "redraw 1.0", "redraw 1.1", "native", "expired",
                     "tray", "show", "sound"):
            requests.clear()
            refresh.clear()
            complete.clear()
            loading.clear()
            audio.clear()
            saves.clear()
            edits.clear()
            removals.clear()
            covers.clear()
            writes.clear()
            pages.clear()
            replied.clear()
            accept.clear()
            lists.clear()
            lists["mix"] = dict(name="Mix", public=False)
            lists.update({f"p{i}": dict(name=f"List {i}", public=False) for i in range(40) if case == "library"})
            restore.set()
            server.case = case
            extensions[:] = ["songLyrics"] + (["formPost"] if case in ("warm", "post") else [])
            extensions += ["indexBasedQueue"] if case == "index" else []
            if case not in ("cold", "warm"):
                refresh.set()
                env.update(XDG_CACHE_HOME=str(Path(tmp) / case), XDG_DATA_HOME=str(Path(tmp) / case),
                           DBUS_SESSION_BUS_ADDRESS=os.environ["DBUS_SESSION_BUS_ADDRESS"])
                server.queue = dict(entry=[])
                if case in ("late", "stale"):
                    refresh.clear()
                    (Path(tmp) / case / "navify").mkdir(parents=True)
                    shutil.copy(Path(tmp) / "navify/data", Path(tmp) / case / "navify")
                settings["lyrics_align"] = 2 if case == "lyrics" else 0
                settings["smooth"] = case == "lyrics"
                settings["zoom"] = float(case[7:]) if case.startswith("redraw") else 1.0
                if case in ("get", "post"):
                    restore.clear()
                    server.queue = dict(entry=[dict(id=k, title=k, duration=60) for k in restored],
                                        current=restored[1], position=6234 if case == "get" else 6233)
                elif case == "sound":
                    for k, gain, rate, length in [("x", 20, 48000, 15), ("y", 30, 44100, 12), ("z", 40, 44100, 20)]:
                        pcm = array("f", bytes(8 * rate * length))
                        pcm[::2] = array("f", [(i + 1) / 2**23 for i in range(rate * length)])
                        pcm[1::2] = array("f", [gain / 100]) * (rate * length)
                        sizes = (len(pcm) * 4 + 36, b"WAVEfmt ", 16, 3, 2, rate, rate * 8, 8, 32, b"data", len(pcm) * 4)
                        songs[k] = struct.pack("<4sI8sIHHIIHH4sI", b"RIFF", *sizes) + pcm.tobytes()
                        server.queue["entry"].append(dict(id=k, title=k, duration=length, suffix="wav", samplingRate=rate))
                    server.queue.update(current="x", position=0)
                    settings["tray"] = False
                    faults["cut", "z"] = 1_500_000
                    pace = Path(tmp) / "pace.py"
                    pace.write_text(PACE)
                    alsa = Path(tmp) / "alsa.conf"
                    alsa.write_text(f'''pcm.null {{ type null }}
pcm.!default {{ type file slave.pcm "null" file "| {sys.executable} {pace}" format "raw" }}''')
                    env["ALSA_CONFIG_PATH"] = str(alsa)
                elif case == "index" or case.startswith("redraw"):
                    server.queue = dict(entry=[dict(id=k, title=k, duration=60) for k in restored],
                                        current=restored[2], currentIndex=2, position=6233)
                elif case == "keys":
                    bus.request_name("org.mpris.MediaPlayer2.navify")
                elif case == "expired":
                    refresh.clear()
                    env["XDG_CACHE_HOME"] = tmp
                    for file in (Path(tmp) / "navify/covers/local").glob("recent0-*"):
                        file.write_bytes(b"damaged")
                elif case == "lyrics":
                    server.queue = dict(entry=[dict(id="s1", title="Song", duration=0)],
                                        current="s1", position=30000)
                elif case == "tray":
                    bus.request_name("org.freedesktop.Notifications")
                    bus.notes = Notes(bus, "/org/freedesktop/Notifications")
                    server.queue = dict(entry=[dict(id=f"s{i}", title=f"Song {i}", duration=120, artist="<A> & B")
                                               for i in range(1, 5)],
                                        current="s1", position=0)
                    env["XDG_CACHE_HOME"] = str(Path(tmp) / "tray cache")
                    cover = Path(env["XDG_CACHE_HOME"]) / "navify/covers/local/s1-640"
                    cover.parent.mkdir(parents=True, exist_ok=True)
                    cover.write_bytes(art)
                    (cover.parent / "colors").write_text("s1 ff0000\n")
                    settings.update(tray=True, notify=True)
                elif case == "show":
                    server.queue["entry"] = [dict(id=f"s{i}", title=f"Song {i}", duration=120)
                                             for i in range(60)]
                    settings["notify"] = False
                elif case == "hover":
                    private = sp.Popen(["dbus-daemon", "--session", "--nofork", "--print-address"],
                                       stdout=sp.PIPE, text=True)
                    env["DBUS_SESSION_BUS_ADDRESS"] = private.stdout.readline().strip()
                server_cfg.update(user="test user", ext=extensions, native=case in ("native", "expired"), jwt="old")
                servers = [server_cfg, dict(id="other", name="Other", url=url, user="other")]
                config.write_text(json.dumps(dict(servers=servers, active="local", settings=settings)))
            with tempfile.TemporaryFile() as log, sp.Popen([sys.argv[1]], env=env, stderr=log) as app:
                try:
                    desktop(app, case)
                except BaseException:
                    log.seek(0)
                    print(log.read().decode(errors="replace")[-3000:], file=sys.stderr)
                    raise
                finally:
                    refresh.set()
                    complete.set()
                    audio.set()
                    restore.set()
                    accept.set()
                    if app.poll() is None:
                        app.kill()
                log.seek(0)
                errors = log.read().decode(errors="replace")
                assert "panicked at" not in errors, errors
    finally:
        reject.set()
        server.shutdown()
        thread.join()
