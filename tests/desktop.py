"""Run with /usr/bin/python3 tests/desktop.py target/debug/navify on Linux."""

import ctypes
import hashlib
import hmac
import json
import os
import queue
import re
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
from gi.repository import Gio, GLib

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
WATCHER_XML = """<node><interface name="org.kde.StatusNotifierWatcher">
<method name="RegisterStatusNotifierItem"><arg name="service" type="s" direction="in"/></method>
<property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
</interface></node>"""
DISCONNECTED = (BrokenPipeError, ConnectionResetError)

ALBUMS_CHIP = (500, 560)
PARK = ("mousemove", 5, 5)
SONGS = (140, 308)
FOLDERS = (140, 372)
PLAYLIST = (140, 500)
FIRST_ROW = (488, 549)
SECOND_ROW = (488, 605)
FIRST_SWITCH = (1151, 223)
LIKED_ROWS = "300x163+375+521"
PAGE = "800x500+400+190"
CYRILLIC_TITLE = "104x20+1042+101"

root = Path(__file__).resolve().parents[1]


def wav_header(codec, rate, bits, size):
    frame = bits // 4
    return struct.pack("<4sI8sIHHIIHH4sI", b"RIFF", size + 36, b"WAVEfmt ", 16, codec, 2,
                       rate, rate * frame, frame, bits, b"data", size)


icon_png = (root / "assets/icons/hicolor/32x32/apps/navify.png").read_bytes()
photo_png = sp.check_output(["convert", "-size", "100x100", "xc:#c82828", "png24:-"])

requests, saves, writes, edits, removals, covers, pages, opens, extensions = ([] for _ in range(9))
lists, faults, sounds = {}, {}, {}
favorites = [dict(id=f"fav{i}", title=f"Favorite {i}", duration=60, starred="2025-01-01")
             for i in range(3)]
mix = favorites.copy()
BROWSE_SONGS = [
    dict(id="b0", title="Moonlight Intro", artist="Luna", artistId="ar0", album="Album 5", albumId="recent5",
         duration=120, lyrics=json.dumps([dict(line=[dict(start=1000, value="Dancing in the moonlight shadow")])])),
    dict(id="b1", title="Solar Flare", artist="Luna", album="Album 0", albumId="recent0",
         duration=150, lyrics=json.dumps([dict(line=[dict(start=2000, value="Bright sun rises")])])),
    dict(id="b2", title="Midnight Echo", artist="Luna", album="Album 1", albumId="recent1",
         duration=180, lyrics=json.dumps([dict(line=[dict(start=3000, value="Quiet midnight rain")])])),
]

reject, refresh, complete, loading, audio, restore, accept, replied = (threading.Event() for _ in range(8))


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


class Keyring(dbus.service.Object):
    """Keeps one password for the Secret Service client of the app."""

    service, item = "org.freedesktop.Secret.Service", "org.freedesktop.Secret.Item"
    prime = int("FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74"
                "020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F1437"
                "4FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED"
                "EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF", 16)
    path = "/org/freedesktop/secrets"

    @dbus.service.method(service, in_signature="sv", out_signature="vo", byte_arrays=True)
    def OpenSession(self, algorithm, public):
        private = int.from_bytes(os.urandom(64), "big")
        shared = pow(int.from_bytes(public, "big"), private, self.prime).to_bytes(128, "big")
        seed = hmac.digest(bytes(32), shared, hashlib.sha256)
        self.secret = hmac.digest(seed, b"\x01", hashlib.sha256)[:16]
        return dbus.ByteArray(pow(2, private, self.prime).to_bytes(128, "big"), variant_level=1), self.path

    @dbus.service.method(service, in_signature="a{ss}", out_signature="aoao")
    def SearchItems(self, attributes):
        return [self.path], dbus.Array(signature="o")

    @dbus.service.method(PROPERTIES, in_signature="ss", out_signature="v")
    def Get(self, interface, name):
        return dbus.Boolean(False, variant_level=1)

    @dbus.service.method(item, in_signature="o", out_signature="(oayays)")
    def GetSecret(self, session):
        salt = os.urandom(16)
        cmd = ["openssl", "enc", "-aes-128-cbc", "-K", self.secret.hex(), "-iv", salt.hex()]
        data = sp.run(cmd, input=b"password", stdout=sp.PIPE, check=True).stdout
        return self.path, dbus.ByteArray(salt), dbus.ByteArray(data), "text/plain"


class Portal(dbus.service.Object):
    interface = "org.freedesktop.portal.Settings"
    space = "org.freedesktop.appearance"
    wm = "org.gnome.desktop.wm.preferences"
    iface = "org.gnome.desktop.interface"

    def __init__(self, bus_name, path):
        super().__init__(bus_name, path)
        self.scheme = 1
        self.layout = None
        self.font = None
        self.gtk_theme = None

    @dbus.service.method(interface, in_signature="as", out_signature="a{sa{sv}}")
    def ReadAll(self, names):
        out = {}
        if self.space in names:
            out[self.space] = {"color-scheme": dbus.UInt32(self.scheme)}
        if self.wm in names:
            wm = {}
            if self.layout is not None:
                wm["button-layout"] = dbus.String(self.layout)
            if self.font is not None:
                wm["titlebar-font"] = dbus.String(self.font)
            if wm:
                out[self.wm] = wm
        if self.iface in names and self.gtk_theme is not None:
            out[self.iface] = {"gtk-theme": dbus.String(self.gtk_theme)}
        return out

    @dbus.service.signal(interface, signature="ssv")
    def SettingChanged(self, space, key, value):
        pass


class Watcher:
    def __init__(self):
        self.ready = threading.Event()
        self.error = None
        self.loop = None
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()
        assert self.ready.wait(5), "The tray watcher did not start."
        if self.error:
            raise self.error

    def _run(self):
        ctx = GLib.MainContext.new()
        ctx.push_thread_default()
        conn, reg, owned = None, 0, False
        dbus_bus = ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus")
        try:
            flags = (Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
                     | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION)
            conn = Gio.DBusConnection.new_for_address_sync(
                os.environ["DBUS_SESSION_BUS_ADDRESS"], flags, None, None)
            iface = Gio.DBusNodeInfo.new_for_xml(WATCHER_XML).interfaces[0]
            reg = conn.register_object(
                "/StatusNotifierWatcher", iface,
                lambda _c, _s, _p, _i, _m, _params, inv: inv.return_value(None),
                lambda _c, _s, _p, _i, _prop: GLib.Variant("b", True),
                None)
            reply = conn.call_sync(
                *dbus_bus, "RequestName", GLib.Variant("(su)", (TRAY_WATCHER, 0)),
                GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 5000, None)
            assert reply.unpack() == (1,), reply.unpack()
            owned = True
            self.loop = GLib.MainLoop(ctx)
            idle = GLib.Idle()
            idle.set_callback(lambda *_: (self.ready.set(), False)[1])
            idle.attach(ctx)
            self.loop.run()
        except BaseException as err:
            self.error = err
            self.ready.set()
        finally:
            if conn:
                if owned:
                    with suppress(GLib.Error):
                        conn.call_sync(
                            *dbus_bus, "ReleaseName", GLib.Variant("(s)", (TRAY_WATCHER,)),
                            GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 5000, None)
                if reg:
                    conn.unregister_object(reg)
                with suppress(GLib.Error):
                    conn.close_sync(None)
            ctx.pop_thread_default()

    def stop(self):
        if self.loop:
            self.loop.quit()
        self.thread.join(5)
        assert not self.thread.is_alive(), "The tray watcher did not stop."


class Library(BaseHTTPRequestHandler):
    """Answers each Subsonic request with the method of the same name."""

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.server.case in ("sound", "pause") and "/stream" in self.path:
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
        if faults.get("http500") == (method, self.key):
            self.send_error(500)
            return
        if self.url.path == "/auth/login":
            if "login" in faults:
                self.send_error(503)
                return
            body = json.dumps(dict(subsonicSalt="s", subsonicToken="t", token="jwt")).encode()
            self.start(200, {"Content-Type": "application/json", "Content-Length": len(body)})
            self.wfile.write(body)
            return
        if self.url.path.startswith("/api/"):
            answer = self.native(method)
        else:
            answer = getattr(self, method.replace("-", "_"), dict)()
        if answer is not None:
            self.send_answer(answer)

    do_POST = do_GET

    def do_CONNECT(self):
        requests.append(("CONNECT", self.path))
        accept.wait(15)
        self.close_connection = True
        self.send_error(502)

    def send_answer(self, answer):
        headers = {}
        if isinstance(answer, list):
            headers = {"X-Total-Count": len(answer), "x-nd-authorization": "new"}
        elif isinstance(answer, dict):
            answer = {"subsonic-response": {"status": "ok", **answer}}
        image = isinstance(answer, bytes)
        body = answer if image else json.dumps(answer).encode()
        kind = "image/png" if image else "application/json"
        try:
            self.start(200, {**headers, "Content-Type": kind, "Content-Length": len(body)})
            self.wfile.write(body)
        except DISCONNECTED:
            quiet = self.server.case in ("expired", "native", "wayland")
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
        old = self.headers["x-nd-authorization"] == "Bearer old"
        if self.server.case == "expired" or self.server.case == "renew" and old:
            with suppress(*DISCONNECTED):
                self.send_error(401)
            return None
        if self.server.case in ("browse", "snapshot"):
            if method == "playlist":
                return [dict(id="mix", name="Mix", songCount=3)]
            if method == "album" and "starred" not in self.query:
                if genre := self.query.get("genre"):
                    return [dict(id="gen0", name=f"{genre} LP", genre=genre, coverArt="gen0")]
                return [dict(id=f"recent{i}", name=f"Album {i}",
                             genre="Electronic" if i == 0 else "Jazz", coverArt=f"recent{i}")
                        for i in range(6)]
            if method == "artist" and "starred" not in self.query:
                return [dict(id="ar0", name="Luna")]
            if method == "song" and "starred" not in self.query:
                start, end = int(self.query.get("_start", 0)), int(self.query.get("_end", 500))
                return BROWSE_SONGS[start:end]
            return []
        if method == "playlist":
            return [dict(id="mix", name="Mix", songCount=3, rules=SMART_RULES)]
        if method == "album" and "starred" not in self.query:
            return [dict(id=f"recent{i}", name=f"Album {i}") for i in range(12)]
        return []

    def ping(self):
        return dict(type="navidrome", openSubsonic=True) if self.server.case == "wayland" else {}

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
        writes.append((self.query.get("currentIndex"), self.query["position"], self.args["id"]))
        return {}

    def savePlayQueue(self):
        args, ids = self.args, self.args.get("id", [])
        form = self.headers.get("Content-Type") == "application/x-www-form-urlencoded"
        saves.append((self.query.get("current"), ids))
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
        if self.server.case in ("browse", "snapshot"):
            if "songOffset" in self.query and not self.query.get("query"):
                rows = BROWSE_SONGS if int(self.query["songOffset"]) == 0 else []
            else:
                q = self.query.get("query", "").lower()
                rows = [s for s in BROWSE_SONGS if q in s["title"].lower() or q in s["artist"].lower()]
            return {"searchResult3": {"song": rows}}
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
        if self.server.case == "dialogs":
            entry = [dict(id=f"d{i}", title=t, artist=a, duration=60 + i * 30)
                     for i, (t, a) in enumerate([("Charlie", "Band C"), ("Alpha", "Band A"), ("Bravo", "Band B")])]
        else:
            entry = mix[1:] if self.server.case == "stale" else mix.copy()
        playlist = dict(id=self.key, name=lists[self.key]["name"], songCount=len(entry), duration=180, entry=entry)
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
        if self.server.case in ("browse", "snapshot"):
            if start:
                return {"albumList2": {"album": []}}
            return {"albumList2": {"album": [
                dict(id=f"recent{i}", name=f"Album {i}",
                     genre="Electronic" if i == 0 else "Jazz", coverArt=f"recent{i}")
                for i in range(6)
            ]}}
        shelf = size == 12 and not start
        tag = self.query["type"] if shelf else "grid"
        end = 12 if shelf else min(31, start + min(7, size))
        names = {"recent1": "Ночь привет"}
        rows = [(f"{tag}{i}", f"Album {i}") for i in range(start, end)]
        return {"albumList2": {"album": [dict(id=k, name=names.get(k, name)) for k, name in rows]}}

    def getGenres(self):
        if self.server.case not in ("browse", "snapshot"):
            return {}
        return {"genres": {"genre": [
            dict(value="Electronic", songCount=5, albumCount=2),
            dict(value="Indie Rock", songCount=4, albumCount=1),
            dict(value="Jazz", songCount=3, albumCount=1),
        ]}}

    def getIndexes(self):
        folders = [dict(id="dir1", name="Rock Vault"), dict(id="dir2", name="Jazz Archive")]
        return {"indexes": {"index": [dict(name="A", artist=folders)]}}

    def getMusicDirectory(self):
        tree = {
            "dir1": ("Rock Vault", [
                dict(id="sub1", title="Live Sets", isDir=True),
                dict(id="b0", title="Moonlight Intro", artist="Luna", duration=120, isDir=False),
            ]),
            "sub1": ("Live Sets", [
                dict(id="b1", title="Solar Flare", artist="Luna", duration=150, isDir=False),
            ]),
            "dir2": ("Jazz Archive", [
                dict(id="b2", title="Midnight Echo", artist="Luna", duration=180, isDir=False),
            ]),
        }
        name, child = tree.get(self.key, ("Folder", []))
        return {"directory": dict(id=self.key, name=name, child=child)}

    def getLyricsBySongId(self):
        if self.server.case != "lyrics":
            return {}
        lines = [dict(value="\u05e9\u05dc\u05d5\u05dd"), *[dict(value="Hello")] * 40]
        return {"lyricsList": {"structuredLyrics": [dict(synced=False, lang="he", line=lines)]}}

    def getArtists(self):
        if self.server.case in ("browse", "snapshot"):
            return {"artists": {"index": [{"artist": [dict(id="ar0", name="Luna")]}]}}
        rows = [dict(id=f"a{i}", name=f"Artist {i}") for i in range(130)]
        return {"artists": {"index": [{"artist": rows}]}}

    def getArtist(self):
        rows = [dict(id=f"r{i}", name=f"Release {i}", year=2000 + i, releaseTypes=[kind])
                for i, kind in enumerate(["Album", "Single"] * 2)] if self.server.case == "banner" else []
        return {"artist": dict(id=self.key, name=f"Artist {self.key[1:]}", album=rows)}

    def getArtistInfo2(self):
        return {"artistInfo2": dict(biography="Luna plays at night.")} if self.server.case == "snapshot" else {}

    def getAlbum(self):
        return {"album": dict(id=self.key, name="Record", coverArt="detail")}

    def getStarred2(self):
        rows = mix.copy() if self.server.case == "resize" else favorites.copy()
        if self.server.case == "hover":
            rows = [dict(id="recent0", title="Same song ID", starred="2025-01-01")]
        refresh.wait(10)
        return {"starred2": {"song": rows}}

    def scrobble(self):
        if self.query["submission"] == "true":
            requests.append(("played", self.key))
        return {}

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
        time.sleep(0 if self.server.case == "pause" else 0.1)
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
    xdo("mousemove", left, top, "click", 1, *PARK, "sleep", 0.25)


def double_click(left, top):
    xdo("mousemove", left, top, "click", "--repeat", 2, "--delay", 90, 1, *PARK)


def right_click(left, top):
    xdo("mousemove", left, top, "click", 3, "sleep", 0.3)


def scroll(steps):
    down = steps > 0
    xdo("mousemove", 1218, 540, "click", "--repeat", abs(steps), "--delay",
        55 if down else 20, 5 if down else 4, *PARK)


def type_text(text, delay=10, pause=0.5):
    xdo("type", "--delay", delay, text)
    time.sleep(pause)


def find_window(app):
    return xdo("search", "--sync", "--onlyvisible", "--pid", app.pid).splitlines()[0]


def pixels(area):
    return sp.check_output(["import", "-window", win, "-crop", area, "-depth", "8", "rgb:-"], timeout=5)


def wait_pixels(area, expected):
    wait_for(lambda: pixels(area) == expected, f"The view did not return to its previous state: {area}", step=0.1)


def stable_pixels(area):
    seen = [pixels(area)]

    def steady():
        time.sleep(0.25)
        current = pixels(area)
        same = current == seen[0]
        seen[0] = current
        return same

    wait_for(steady, f"The view did not settle: {area}", step=0)
    return seen[0]


def one_color(area):
    return len(set(pixels(area))) == 1


def is_gap(left):
    return pixels(f"8x100+{left}+130") == bytes(8 * 100 * 3)


def cpu_ticks():
    return sum(map(int, Path(f"/proc/{app.pid}/stat").read_text().split()[13:15]))


def font_codepoints(data):
    """Returns every Unicode code point mapped to a non-zero glyph in a TTF font."""
    tables = struct.unpack_from(">H", data, 4)[0]
    cmap = next(off for i in range(tables)
                for tag, _, off, _ in [struct.unpack_from(">4sIII", data, 12 + i * 16)] if tag == b"cmap")
    _, count = struct.unpack_from(">HH", data, cmap)
    points = set()
    for i in range(count):
        _, _, sub = struct.unpack_from(">HHI", data, cmap + 4 + i * 8)
        off = cmap + sub
        fmt = struct.unpack_from(">H", data, off)[0]
        if fmt == 4:
            seg2 = struct.unpack_from(">H", data, off + 6)[0]
            segs = seg2 // 2
            ends = struct.unpack_from(f">{segs}H", data, off + 14)
            starts = struct.unpack_from(f">{segs}H", data, off + 16 + seg2)
            deltas = struct.unpack_from(f">{segs}h", data, off + 16 + 2 * seg2)
            base = off + 16 + 3 * seg2
            offsets = struct.unpack_from(f">{segs}H", data, base)
            for idx, (s, e, d, ro) in enumerate(zip(starts, ends, deltas, offsets)):
                if s == 0xFFFF:
                    continue
                for cp in range(s, e + 1):
                    gid = (cp + d) & 0xFFFF if ro == 0 else struct.unpack_from(
                        ">H", data, base + idx * 2 + ro + (cp - s) * 2)[0]
                    if ro and gid:
                        gid = (gid + d) & 0xFFFF
                    if gid:
                        points.add(cp)
        elif fmt == 12:
            groups = struct.unpack_from(">I", data, off + 12)[0]
            for j in range(groups):
                s, e, g = struct.unpack_from(">III", data, off + 16 + j * 12)
                points.update(cp for cp in range(s, e + 1) if g + (cp - s))
    return points


def check_icon_fonts():
    theme = (root / "src/theme.rs").read_text()
    for module, font in (("icon", "assets/fonts/lucide.ttf"), ("fill", "assets/fonts/phosphor-fill.ttf")):
        body = theme.split(f"pub mod {module} {{", 1)[1].split("\n}", 1)[0]
        codes = [int(c, 16) for c in re.findall(r"\\u\{([0-9a-fA-F]+)\}", body)]
        assert codes, f"The {module} module has no icons."
        points = font_codepoints((root / font).read_bytes())
        missing = [hex(c) for c in codes if c not in points]
        assert not missing, f"{font} has no glyph for {missing}."


def quit_app():
    xdo("key", "ctrl+w")
    assert app.wait(timeout=10) == 0


def saved_pages():
    data = (Path(env["XDG_CACHE_HOME"]) / "navify/data").read_bytes()
    return json.loads(zlib.decompress(data, -15))[1]


def media_player():
    wait_for(lambda: bus.name_has_owner(MPRIS), "no MPRIS owner")
    return bus.get_object(MPRIS, "/org/mpris/MediaPlayer2", introspect=False)


def media_property(player, name):
    return player.Get(PLAYER, name, dbus_interface=PROPERTIES)


def set_position(player, second):
    track = dbus.ObjectPath(str(media_property(player, "Metadata")["mpris:trackid"]))
    player.SetPosition(track, dbus.Int64(second * 1e6), dbus_interface=PLAYER)


def restored_songs():
    return [dict(id=k, title=k, duration=60) for k in RESTORED]


def use_saved_pages():
    refresh.clear()
    folder = Path(env["XDG_CACHE_HOME"]) / "navify"
    folder.mkdir(parents=True)
    shutil.copy(Path(tmp) / "navify/data", folder)


def open_liked_songs():
    wait(None, "getStarred2")
    xdo("key", "alt+shift+s", "sleep", 0.5)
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
    yield
    open_liked_songs()
    refresh.set()
    wait("fav2")

    xdo("key", "alt+Left", "sleep", 0.5)
    wait("recent0")
    (Path(tmp) / "title").write_bytes(stable_pixels(CYRILLIC_TITLE))
    assert ("getCoverArt", "random0") not in requests
    same = lambda a, b: lambda: pixels(a) == pixels(b)
    wait_for(same("6x9+349+390", "6x9+339+390"), "A small cover is left of its card.", step=0.1)
    wait_for(same("3x9+361+390", "3x9+1006+390"), "The last card is not full.", step=0.1)
    scroll(14)
    wait("random0")
    click(140, 146)
    click(140, 244)
    for i in range(16):
        wait(f"grid{i}")
    assert ("getCoverArt", "grid30") not in requests
    click(405, 366)
    wait("detail")
    header = "750x190+355+120"
    detail = pixels(header)
    xdo("key", "alt+Left")
    wait_for(lambda: pixels(header) != detail, "Back did not close the album.")
    before = len(requests)
    click(405, 366)
    assert pixels(header) == detail
    assert not any(m in ("getAlbum", "getCoverArt") for m, _ in requests[before:])
    xdo("key", "alt+Left", "sleep", 0.4)
    scroll(18)
    wait("grid30")

    click(214, 146)
    click(140, 244)
    wait("a0")
    xdo("mousemove", 405, 366)
    wait("Artist 0", "getTopSongs")
    assert requests.count(("getArtist", "a0")) == 1
    scroll(80)
    wait("a129")
    assert requests.count(("getArtists", None)) == 1

    xdo("key", "alt+shift+s")
    wait("fav2")

    unselected = pixels(LIKED_ROWS)
    for extend in (("key", "shift+Down"), ("mousemove", 480, 605, "keydown", "shift", "click", 1, "keyup", "shift", *PARK)):
        click(480, 549)
        one = pixels(LIKED_ROWS)
        xdo(*extend)
        wait_for(lambda: pixels(LIKED_ROWS) not in (one, unselected), "Shift did not select a second row.")
        two = pixels(LIKED_ROWS)
        click(480, 549)
        app.send_signal(signal.SIGSTOP)
        xdo(*extend)
        app.send_signal(signal.SIGCONT)
        wait_pixels(LIKED_ROWS, two)
    xdo("key", "Escape")
    wait_pixels(LIKED_ROWS, unselected)
    xdo("key", "ctrl+a", "sleep", 0.3)
    right_click(480, 549)
    xdo("mousemove", 580, 581, "sleep", 0.4, "mousemove", 770, 581, "sleep", 0.3,
        "mousemove", 810, 660, "sleep", 0.3, "click", 1, *PARK)
    wait(None, "updatePlaylist")
    assert edits == [("mix", ["fav0", "fav1", "fav2"])], edits
    xdo("key", "Escape")
    wait_pixels(LIKED_ROWS, unselected)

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

    xdo("key", "alt+shift+h", "sleep", 0.6)
    scroll(-40)
    time.sleep(0.4)
    click(664, 112)
    wait("mix", "getPlaylist")
    xdo("key", "ctrl+f", "sleep", 0.3)
    type_text("absent")
    before = len(requests)
    click(369, 421)
    time.sleep(0.5)
    assert requests.count(("getPlaylist", "mix")) == 1, requests[-8:]
    assert not any(m == "stream" for m, _ in requests[before:]), requests[before:]
    xdo("key", "ctrl+f", "sleep", 0.2, "key", "ctrl+a")
    type_text("favorite 1")
    right_click(480, 599)
    xdo("mousemove", 600, 287, "click", 1, *PARK)
    wait(None, "updatePlaylist", 2)
    assert removals == ["1"], removals
    xdo("key", "Escape", "sleep", 0.3)

    xdo("key", "ctrl+l")
    wait(None, "getGenres")
    type_text("track", pause=0)
    wait("track", "search3")
    xdo("key", "ctrl+a", "type", "--delay", 5, "other")
    xdo("key", "ctrl+a", "BackSpace", "sleep", 0.4)
    assert keys_of("search3") == ["track"]
    xdo("key", "ctrl+k", "sleep", 0.3, "type", "zzz")
    xdo("key", "Return", "sleep", 0.4)
    shown = pixels(PAGE)
    xdo("key", "Escape", "sleep", 0.3)
    assert pixels(PAGE) != shown, "Enter with no result closed the quick search."
    xdo("key", "ctrl+k", "sleep", 0.3, "key", "Down", "key", "Return")
    wait("recent1", "getAlbum")
    quit_app()
    assert not writes


def case_warm():
    extensions.append("formPost")
    compose = Path(env["XDG_CACHE_HOME"]) / "navify/compose"
    saved = [(path.name, path.stat().st_mtime_ns) for path in compose.iterdir()]
    assert saved, "The first start did not save the key compose table."
    no_fonts = Path(tmp) / "fonts.conf"
    no_fonts.write_text("<fontconfig><dir>/dev/null</dir></fontconfig>")
    env["FONTCONFIG_FILE"] = str(no_fonts)
    yield
    del env["FONTCONFIG_FILE"]
    title = (Path(tmp) / "title").read_bytes()
    wait_for(lambda: pixels(CYRILLIC_TITLE) == title, "The start did not load the font of a saved title.")
    assert saved == [(path.name, path.stat().st_mtime_ns) for path in compose.iterdir()]
    open_liked_songs()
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

    xdo("windowsize", "--sync", win, 1000, 800, "sleep", 0.4)
    assert is_gap(308)
    assert not is_gap(80)
    xdo("key", "alt+shift+q", "sleep", 0.4)
    assert is_gap(80)
    assert is_gap(664)
    assert not is_gap(308)
    xdo("key", "alt+shift+q")
    xdo("windowsize", "--sync", win, 1280, 800, "sleep", 0.4)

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
    xdo("mousemove", *SECOND_ROW, "keydown", "shift", "click", 1, "keyup", "shift", *PARK, "sleep", 0.25)
    right_click(*FIRST_ROW)
    click(600, 700)
    xdo("key", "space", "sleep", 0.3, "key", "space")
    wait("s0", "savePlayQueue", 3)
    expected = ["s0", "s1", "s0", "s1"] + [f"s{i}" for i in range(2, TOTAL_SONGS)]
    assert saves[-1] == ("s1", expected), saves[-1]
    xdo("key", "Escape", "sleep", 0.2)
    right_click(*FIRST_ROW)
    beside = "100x20+760+230"
    shut = pixels(beside)
    xdo(*PARK, "key", "Down", "Return", "sleep", 0.3)
    assert pixels(beside) != shut, "The submenu did not open next to its item."
    xdo("key", "Escape", "sleep", 0.2)

    scroll(14)
    wait("s70")
    assert ("s70", "128") in covers
    assert ("getCoverArt", "s99") not in requests
    assert covers.count(("s0", "128")) == 1
    scroll(-40)
    time.sleep(0.4)
    assert ("getCoverArt", "s99") not in requests

    xdo("key", "alt+shift+q", "sleep", 0.4)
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
    xdo("key", "alt+shift+q", "sleep", 0.3)

    xdo("key", "alt+shift+j")
    wait("s1", "getLyricsBySongId")
    xdo("key", "alt+shift+j", "sleep", 0.3)
    click(140, 437)
    wait(None, "getInternetRadioStations")
    click(480, 230)
    wait(None, "local-radio")
    xdo("key", "alt+shift+j", "sleep", 0.3)
    main = "400x180+336+124"
    before = pixels(main)
    click(1027, 756)
    assert pixels(main) != before
    xdo("key", "alt+Left", "sleep", 0.4)
    assert pixels(main) == before
    assert keys_of("getLyricsBySongId") == ["s1"]
    xdo("key", "alt+shift+j", "sleep", 0.3)

    click(*SONGS)
    wait("s1")
    streams = requests.count(("stream", "s0"))
    double_click(*FIRST_ROW)
    wait("s0", "stream", streams + 1)
    now = int(time.time())
    toggle_like(FIRST_ROW[1])
    wait("s0", "star")
    quit_app()
    assert writes[-1][:4] == ("POST", "/rest/savePlayQueue", False, True), writes[-1]
    song = saved_pages()["lib"]["songs"][0]
    times = [time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(now + i)) for i in range(10)]
    assert song["id"] == "s0" and song.get("starredAt") in times, f"The new liked song has no date: {song}"


def case_restore():
    post = server.case == "restore POST"
    extensions.extend(["formPost"] if post else [])
    restore.clear()
    position = 6233 if post else 6234
    server.queue = dict(entry=restored_songs(), current=RESTORED[1], position=position)
    yield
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
    assert writes == [("POST" if post else "GET", "/rest/savePlayQueue", not post, post,
                       ["test user"], ["c &d"], [str(position - 5000)], RESTORED)], writes


def case_index():
    extensions.append("indexBasedQueue")
    server.queue = dict(entry=restored_songs(), current=RESTORED[2], currentIndex=2, position=6233)
    yield
    wait("a+b", "stream")
    xdo("key", "shift+Left")
    quit_app()
    assert writes == [("2", "1233", RESTORED)], writes


def case_keys():
    bus.request_name(MPRIS)
    settings["pins"] = ["playlist:mix"]
    yield
    del settings["pins"]
    wait(None, "getStarred2")
    assert bus.name_has_owner(f"{MPRIS}.instance{app.pid}")
    bus.release_name(MPRIS)
    xdo(*PARK, "key", "ctrl+comma")
    wait(None, "getGenres")

    find_setting("shuffle")
    area = "840x130+350+162"
    controls = "198x40+541+722"
    normal = pixels(controls)
    filtered = pixels(area)
    xdo("mousemove", *FIRST_SWITCH, "click", 1, *PARK, "sleep", 0.25, "key", "Escape", "sleep", 0.3)
    wait_pixels(area, filtered)
    click(*FIRST_SWITCH)
    assert pixels(area) != filtered
    xdo("key", "Tab")
    wait_pixels(area, filtered)
    xdo("key", "ctrl+s", "sleep", 0.3)
    assert pixels(controls) != normal
    click(*FIRST_SWITCH)
    xdo("key", "Num_Lock", "key", "Num_Lock", "key", "ctrl+r", "sleep", 0.3)
    assert pixels(area) != filtered
    xdo("key", "ctrl+r")
    wait_pixels(controls, normal)
    xdo("key", "ctrl+s", "sleep", 0.25)
    assert pixels(controls) == normal

    dialog = "450x390+410+144"
    xdo("key", "ctrl+slash", "sleep", 0.35)
    shown = pixels(dialog)
    xdo("key", "ctrl+n", "key", "alt+Left", "sleep", 0.25)
    assert pixels(dialog) == shown
    assert not keys_of("createPlaylist")
    xdo("key", "ctrl+slash", "sleep", 0.25)
    assert pixels(dialog) != shown
    xdo("key", "ctrl+f", "key", "ctrl+a", "type", "{}")
    xdo("key", "ctrl+a", "key", "ctrl+c")
    type_text("clipboard", 35)
    click(*FIRST_SWITCH)
    xdo("key", "ctrl+f", "key", "ctrl+a", "type", '{"pins": ["album:x"], "vol_step": 5}')
    xdo("key", "ctrl+a", "key", "ctrl+c")
    type_text("clipboard", 35)
    click(*FIRST_SWITCH)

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
    saved = json.loads(config.read_text())["settings"]
    assert saved["keys"] == {"shuffle": "C+R", "repeat": ""}
    assert (saved["pins"], saved["vol_step"]) == (["playlist:mix"], 5), (saved["pins"], saved["vol_step"])


def case_quit():
    yield
    wait(None, "getStarred2")
    xdo("key", "ctrl+comma")
    wait(None, "getGenres")
    find_setting("zoom")
    area = "200x120+940+256"
    closed = pixels(area)
    click(1056, 221)
    assert pixels(area) != closed, "The Zoom list did not open."
    xdo("key", "ctrl+q")
    assert app.wait(timeout=1) == 0
    assert saved_pages()["lib"]["playlists"]


def case_quick():
    server.queue = dict(entry=[dict(id="s1", title="Song", duration=120)], current="s1", position=0)
    settings.update(tray=True, notify=False)
    yield
    wait("s1", "stream")
    player = media_player()
    xdo("key", "space")
    wait_for(lambda: media_property(player, "PlaybackStatus") == "Playing", "Playback did not start.")
    xdo("key", "ctrl+k")
    type_text("track", pause=0)
    wait("track", "search3")
    xdo("key", "ctrl+q")
    assert app.wait(timeout=1) == 0
    assert ("savePlayQueue", "s1") in requests, requests[-10:]


def find_setting(text):
    xdo("key", "ctrl+f", "key", "ctrl+a")
    type_text(text, 35)


def open_partial_queue():
    wait(None, "getStarred2")
    wait("newest0")
    click(*SONGS)
    wait("s1")
    play_partial()


def case_clear():
    yield
    open_partial_queue()
    xdo("key", "alt+shift+q", "sleep", 0.45)
    click(1211, 257)
    check_late_songs((["s1"], writes[0][6], ["s1"]))


def case_move():
    yield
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
    ids = [f"s{i}" for i in range(TOTAL_SONGS)]
    ids.insert(4, ids.pop(2))
    check_late_songs((["s1"], writes[0][6], ids), [0, 1700, 3400, 5003])


def check_late_songs(expected, loaded=(0,)):
    complete.set()
    assert replied.wait(5)
    limit = time.monotonic() + 5
    while len(pages) < len(loaded) and time.monotonic() < limit:
        time.sleep(0.05)
    time.sleep(0.55)
    quit_app()
    assert pages == list(loaded), pages
    assert len(writes) == 2 and writes[-1][5:] == expected, writes


def case_shuffle():
    yield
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


def case_stale():
    use_saved_pages()
    yield
    wait(None, "getStarred2")
    click(*PLAYLIST)
    wait("mix", "getPlaylist")
    click(480, 592)
    xdo("key", "Delete", "sleep", 0.5)
    refresh.set()
    time.sleep(1)
    assert not removals, "The app removed a song that the user did not select."


def case_late():
    use_saved_pages()
    yield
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


def case_hover():
    private_bus = sp.Popen(["dbus-daemon", "--session", "--nofork", "--print-address"],
                           stdout=sp.PIPE, text=True)
    env["DBUS_SESSION_BUS_ADDRESS"] = private_bus.stdout.readline().strip()
    yield
    wait("recent0")
    xdo(*PARK, "sleep", 0.25, "mousemove", 872, 109, "sleep", 0.04, *PARK, "sleep", 0.35)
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
    private_bus.terminate()
    private_bus.wait()
    xdo("sleep", 0.3, "key", "ctrl+Down", "sleep", 0.4)
    toast = "760x44+260+653"
    message = pixels(toast)
    xdo("sleep", 5.5)
    assert pixels(toast) != message, "The message about the media controls stays."


def case_banner():
    settings.update(banners=True)
    env["HTTPS_PROXY"] = server_config["url"]
    yield
    wait("recent0")
    click(214, 146)
    click(140, 244)
    wait("a0")
    click(405, 366)
    site = "www.theaudiodb.com:443"
    wait(site, "CONNECT")
    page = "750x500+355+70"
    loading_page = stable_pixels(page)
    accept.set()
    time.sleep(0.8)
    assert pixels(page) == loading_page, "The artist page changed after the banner request failed."
    click(*ALBUMS_CHIP)
    albums = stable_pixels(page)
    assert albums != loading_page, "The chip did not change the releases."
    xdo("key", "alt+Left", "sleep", 0.4, "key", "alt+Right")
    wait(site, "CONNECT", 2)
    wait_pixels(page, albums)
    del env["HTTPS_PROXY"]


def case_library():
    lists.update({f"p{i}": dict(name=f"List {i}", public=False) for i in range(40)})
    yield
    wait(None, "getStarred2")
    wait("mix")

    rows = "180x400+84+230"
    title = "300x60+320+60"
    finder = (40, 190)
    top = pixels(rows)
    xdo("mousemove", *PLAYLIST, "click", "--repeat", 40, "--delay", 20, 5, *PARK)
    wait("p39")
    low = pixels(rows)
    assert low != top
    click(72, 97)
    assert pixels(rows) != low, "The library did not collapse."
    click(40, 97)
    wait_pixels(rows, low)
    click(*finder)
    assert pixels(rows) == low, "The search field moved the library list."
    type_text("List")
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
    xdo("key", "ctrl+a", "BackSpace", "Escape", "sleep", 0.4)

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
    check_selected_row()
    click(640, 37)
    type_text("Track")
    time.sleep(0.5)
    assert not any(m == "getAlbum" and not key for m, key in requests), "The app asked for an album with no ID."
    click(392, 100)
    check_selected_row()
    xdo("key", "ctrl+k", "sleep", 0.3, "type", "--delay", 35, "list 1")
    wait("list 1", "search3")
    xdo("key", "7")
    wait("list 17", "search3")
    assert ("getPlaylist", "p17") not in requests
    results = "600x500+300+160"
    first = pixels(results)
    xdo("key", *["Down"] * 10, "sleep", 0.4)
    assert pixels(results) != first
    xdo("key", "BackSpace", "7")
    wait_pixels(results, first)
    xdo("key", "Return")
    wait("p17", "getPlaylist")


def check_selected_row():
    menu_button = "16x8+1168+678"
    xdo("mousemove", 700, 590, "click", 1, *PARK, "key", "Down", "Down", "Down", "sleep", 0.4)
    row = pixels("1x50+346+659")
    assert min(row) == max(row) > 80, "The selected row is not fully in view."
    assert one_color(menu_button), "A row without the pointer shows its menu button."
    xdo("mousemove", 600, 684, "click", 3, "sleep", 0.2, "mousemove", 660, 600, "sleep", 0.4)
    assert not one_color(menu_button), "The row of the open menu does not show its buttons."
    xdo("key", "Escape", "sleep", 0.4)
    assert one_color(menu_button), "The row of the closed menu shows its menu button."


def case_lyrics():
    settings.update(lyrics_align=2, smooth=True)
    server.queue = dict(entry=[dict(id="s1", title="Song", duration=0)], current="s1", position=30000)
    yield
    wait("s1")
    click(1027, 756)
    wait("s1", "getLyricsBySongId")
    assert max(pixels("8x2+640+775")) < 200, "The progress bar of a song with no length is full."
    for top in (112, 170):
        line = pixels(f"60x40+1108+{top}")
        assert line.count(line[:3]) * 3 < len(line), f"The line at {top} is not at the right edge."
    lyrics = pixels(PAGE)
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
    scroll(20)
    click(1027, 756)
    wait_pixels(PAGE, lyrics)


def case_redraw():
    settings["zoom"] = float(server.case.split()[1])
    server.queue = dict(entry=restored_songs(), current=RESTORED[2], currentIndex=2, position=6233)
    yield
    wait(None, "getStarred2")
    wait("recent0")
    time.sleep(0.4)
    if settings["zoom"] == 1.0:
        for left, top in ((565, 88), (356, 299)):
            corner, edge = pixels(f"1x1+{left}+{top}"), pixels(f"1x1+{left + 20}+{top}")
            assert corner != edge, f"The cover at {left}, {top} has no round corner."
    window = "1280x800+0+0"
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
        xdo(*args, "sleep", 0.45)
        partial = pixels(window)
        xdo("windowsize", "--sync", win, 1280, 799, "sleep", 0.15,
            "windowsize", "--sync", win, 1280, 800, "sleep", 0.45)
        full = pixels(window)
        blinks = 12 if {"ctrl+k", "Down", 330} & set(args) else 0
        while full != partial and blinks:
            blinks -= 1
            time.sleep(0.1)
            full = pixels(window)
        bad = [i // 3 for i in range(0, len(full), 3) if full[i:i + 3] != partial[i:i + 3]]
        assert not bad, f"{step}. {args}: {len(bad)} pixels are old, first {divmod(bad[0], 1280)}"

    card = "950x550+320+110"

    xdo("key", "alt+shift+h", *PARK, "sleep", 0.6)
    idle = pixels(card)
    xdo("mousemove", 400, 400, "sleep", 1)
    assert pixels(card) != idle
    start = cpu_ticks()
    time.sleep(1)
    assert cpu_ticks() - start <= 1, "The hover animation of a card does not stop."
    xdo(*PARK, "sleep", 0.6)
    assert pixels(card) == idle, "The card keeps its play button."


def case_native():
    server_config["native"] = True
    yield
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


def case_expired():
    server_config["native"] = True
    refresh.clear()
    env["XDG_CACHE_HOME"] = tmp
    for file in (Path(tmp) / "navify/covers/local").glob("recent0-*"):
        file.write_bytes(b"damaged")
    yield
    wait(None, "getAlbumList2")
    cards = "880x30+340+500"
    home = pixels(cards)
    refresh.set()
    wait(None, "getStarred2")
    assert pixels(cards) == home, "The expired session cleared the home page."
    assert ("getCoverArt", "recent0") in requests, "The app did not replace a damaged cover."
    complete.set()
    assert not loading.is_set() or replied.wait(5)


def case_renew():
    server_config["native"] = True
    faults["login"] = True
    bus.request_name("org.freedesktop.secrets")
    keyring = Keyring(bus, Keyring.path)
    loop = GLib.MainLoop()
    thread = threading.Thread(target=loop.run)
    thread.start()
    try:
        yield
        wait(None, "login")
        wait(None, "getStarred2")
        time.sleep(1.5)
        logins = requests.count(("login", None))
        assert logins < 5, f"The app sent {logins} logins during a server fault."
        faults.clear()
        requests.clear()
        click(*SONGS)
        wait(None, "login")
        wait(None, "song")
        time.sleep(0.5)
        assert requests.count(("login", None)) == 1, requests
        quit_app()
        assert json.loads(config.read_text())["servers"][0]["jwt"] in ("jwt", "new")
    finally:
        loop.quit()
        thread.join()
        keyring.remove_from_connection()
        bus.release_name("org.freedesktop.secrets")


def case_resize():
    lists["long"] = dict(name="Very Long Playlist Name " * 6, public=False)
    yield
    wait(None, "getStarred2")
    wait("recent0")
    for name, area in [("home", "24x24+390+20"), ("search", "24x24+446+20"), ("settings", "24x24+1198+20")]:
        assert not one_color(area), f"The {name} icon did not render."

    xdo("windowsize", win, 1240, 780, "sleep", 0.06, "key", "ctrl+equal", "sleep", 0.5,
        "mousemove", 700, 500, "click", "--repeat", 6, "--delay", 20, 5, *PARK)
    wait("random0")
    xdo("key", "ctrl+comma", "key", "ctrl+0", "windowsize", win, 1000, 700, "sleep", 0.6)
    app.send_signal(signal.SIGSTOP)
    xdo("key", "ctrl+equal", "windowsize", win, 1280, 800, *PARK, "sleep", 0.1)
    app.send_signal(signal.SIGCONT)
    time.sleep(0.8)
    batched = pixels("1280x650+0+0")
    xdo("windowsize", win, 1281, 801, "sleep", 0.4, "windowsize", win, 1280, 800, "sleep", 0.5)
    assert pixels("1280x650+0+0") == batched, "A resize together with a zoom gave the wrong layout."
    xdo("key", "ctrl+0", "sleep", 0.3)

    xdo("key", "ctrl+l")
    wait(None, "getGenres")
    type_text("test", pause=0.35)
    xdo(*PARK, "sleep", 0.35)
    for width, height in ((1401, 900), (1400, 900)):
        xdo("windowsize", "--sync", win, width, height, "sleep", 0.45)
        bar = pixels(f"{width}x64+0+0")
        px = lambda x, y: bar[(y * width + x) * 3:(y * width + x) * 3 + 3]
        dividers = [x for x in range(width) if px(x, 21) == b"\x7c\x7c\x7c"]
        assert len(dividers) == 1, f"The Search divider at {width}x{height} is not 1 px: {dividers}"
        div = dividers[0]
        x_right = max(x for x in range(max(0, div - 45), div) if any(px(x, y)[0] > 0x30 for y in range(20, 44)))
        gap = div - x_right - 1
        assert gap == 15, f"The Search clear gap at {width}x{height} is {gap} px, not 15 px."

    xdo("key", "alt+shift+h", *PARK, "sleep", 0.4)
    assert is_gap(1352), "The collapsed right rail gap is absent at 1400x900."
    xdo("windowsize", "--sync", win, 740, 600, "sleep", 0.45)
    assert is_gap(732), "The right window border is absent at 740x600."
    assert not is_gap(692), "A dead right rail appeared at 740x600."
    assert pixels("1x1+720+480") == b"\x12\x12\x12", "The main panel did not reach the right edge at 740x600."

    xdo("windowsize", "--sync", win, 500, 480, "sleep", 0.45)
    assert is_gap(492), "The right window border is absent at 500x480."
    assert not one_color("40x40+86+12"), "The Home button did not render at 500x480."
    assert not one_color("92x48+400+8"), "The top bar right controls did not render at 500x480."
    assert pixels("4x64+496+0") == bytes(4 * 64 * 3), "The top bar spilled past the right edge at 500x480."
    bar500 = pixels("500x64+0+0")
    px500 = lambda x, y: bar500[(y * 500 + x) * 3:(y * 500 + x) * 3 + 3]
    div500 = [x for x in range(500) if px500(x, 21) == b"\x7c\x7c\x7c"]
    assert len(div500) == 1, f"The Search divider at 500x480 is not 1 px: {div500}"
    assert not one_color("120x48+190+400"), "The player bar controls did not render at 500x480."
    assert not one_color("140x48+352+412"), "The player bar tools did not render at 500x480."
    assert pixels("4x88+496+392") == bytes(4 * 88 * 3), "The player bar spilled past the right edge at 500x480."

    xdo("key", "alt+shift+s", "key", "alt+shift+l", "windowsize", "--sync", win, 800, 600, "sleep", 0.45)
    wait("fav2")
    click(400, 120)
    xdo("key", "Escape", *PARK, "sleep", 0.35)
    clean = pixels("800x600+0+0")
    for click_x, main_area, sub_area in (
        (260, "210x220+270+220", "200x100+520+140"),
        (340, "210x220+370+220", "240x100+20+140"),
    ):
        right_click(click_x, 490)
        main_only = pixels(main_area)
        sub_closed = pixels(sub_area)
        xdo(*PARK, "key", "Down", "Return", "sleep", 0.35)
        assert pixels(sub_area) != sub_closed, f"The submenu at x={click_x} did not open on the wider side."
        assert pixels(main_area) == main_only, f"The submenu at x={click_x} overlapped the main menu."
        assert max(pixels("4x440+796+70")) <= 0x12, "The submenu spilled past the right border."
        assert pixels("4x440+0+70") == bytes(4 * 440 * 3), "The submenu spilled past the left border."
        xdo("key", "Escape", "sleep", 0.15, "key", "Escape", *PARK, "sleep", 0.35)
        wait_pixels("800x600+0+0", clean)

    right_click(260, 490)
    xdo(*PARK, "key", "Down", "Return", "sleep", 0.25)
    xdo("key", "Escape", "sleep", 0.15, "key", "Escape", "sleep", 0.2)
    for width, height in ((1401, 900), (1100, 760), (800, 600), (1400, 900), (1280, 800)):
        xdo("windowsize", "--sync", win, width, height, "sleep", 0.08)
    time.sleep(0.55)
    xdo("windowsize", "--sync", win, 800, 600, "sleep", 0.45)
    assert pixels("800x600+0+0") == clean, "Menu shadow pixels remained after close and resize."
    xdo("windowsize", "--sync", win, 1280, 800, *PARK, "sleep", 0.55)
    start = cpu_ticks()
    time.sleep(1.0)
    assert cpu_ticks() - start == 0, f"The app used {cpu_ticks() - start} CPU ticks while idle after resize."


def case_dialogs():
    lists["zebra"] = dict(name="Zebra Mix", public=False)
    yield
    wait(None, "getStarred2")
    wait("recent0")
    modal_area = "600x500+340+150"
    clean = pixels(modal_area)

    xdo("key", "question", "sleep", 0.35)
    assert pixels(modal_area) != clean, "The ? key did not open the shortcuts dialog."
    xdo("key", "ctrl+n", "sleep", 0.25)
    assert not keys_of("createPlaylist"), "A background shortcut ran while the shortcuts dialog was open."
    xdo("key", "question", "sleep", 0.35)
    wait_pixels(modal_area, clean)
    xdo("key", "question", "sleep", 0.3, "key", "Escape", "sleep", 0.35)
    wait_pixels(modal_area, clean)

    xdo("key", "ctrl+k", "sleep", 0.35)
    assert pixels(modal_area) != clean, "Ctrl+K did not open Quick Search."
    xdo("key", "Escape", "sleep", 0.35)
    wait_pixels(modal_area, clean)
    xdo("key", "ctrl+k", "sleep", 0.35)
    unfiltered_q = pixels("600x400+340+200")
    type_text("zebra", 20, 0.4)
    assert pixels("600x400+340+200") != unfiltered_q, "Quick Search did not filter the list."
    xdo("key", "Return")
    wait("zebra", "getPlaylist")

    rows = "420x168+350+568"
    wait_for(lambda: not one_color(rows), "The playlist rows did not render.")
    custom = pixels(rows)
    xdo("key", "ctrl+f", "sleep", 0.3)
    type_text("bravo", 20, 0.4)
    filtered = pixels(rows)
    assert filtered != custom, "Ctrl+F did not filter the playlist."
    xdo("key", "ctrl+a", "BackSpace", "Escape", *PARK, "sleep", 0.35)
    wait_pixels(rows, custom)

    picker_btn = (1175, 418)
    click(*picker_btn)
    xdo("key", "Down", "Down", "Return", "sleep", 0.35)
    asc = pixels(rows)
    assert asc != custom, "The Title sort did not reorder the playlist."
    click(*picker_btn)
    xdo("key", "Down", "Down", "Return", "sleep", 0.35)
    desc = pixels(rows)
    assert desc != asc and desc != custom, "The second Title sort did not reverse the playlist."
    click(*picker_btn)
    xdo("key", "Down", "Down", "Return")
    wait_pixels(rows, asc)

    xdo("key", "ctrl+a", "sleep", 0.3)
    selected = pixels(rows)
    assert selected != asc, "Ctrl+A did not select the playlist rows."
    xdo("key", "Escape", "sleep", 0.3)
    wait_pixels(rows, asc)

    right_panel = "340x640+932+64"
    closed = pixels(right_panel)
    xdo("key", "alt+shift+j", *PARK, "sleep", 0.4)
    assert pixels(right_panel) != closed, "The empty Now playing panel did not open."
    click(1240, 96)
    wait_pixels(right_panel, closed)

    xdo("key", "ctrl+comma", "sleep", 0.3, "key", "ctrl+f", "sleep", 0.3)
    type_text("crossfade", 20, 0.4)
    setting = "840x100+350+170"
    found = pixels(setting)
    type_text(" ")
    assert pixels(setting) == found, "A space after the search text hid the setting."


def case_browse():
    server_config["native"] = True
    favorites[:] = [dict(BROWSE_SONGS[i], starred="2025-01-01") for i in (1, 0, 2)]
    settings["lyrics_search"] = True
    yield
    wait(None, "getScanStatus")
    wait("recent0")
    wait_for(lambda: (Path(env["XDG_CACHE_HOME"]) / "navify/lyrics").exists(), "The lyrics index did not finish.", 10)
    large = {(f"recent{i}", "640") for i in range(6)}
    wait_for(lambda: large <= set(covers), "The app did not load the large covers in advance.")

    click(*FOLDERS)
    wait(None, "getIndexes")
    assert not one_color("400x120+340+202"), "The Folders page did not render."
    click(480, 230)
    wait("dir1", "getMusicDirectory")
    click(480, 230)
    wait("sub1", "getMusicDirectory")

    faults["http500"] = ("createPlaylist", None)
    toast = "760x44+260+653"
    no_toast = pixels(toast)
    xdo("key", "ctrl+n")
    wait(None, "createPlaylist")
    wait_for(lambda: pixels(toast) != no_toast and b"\xff\xff\xff" in pixels(toast),
             "The HTTP 500 error did not show a toast.")
    faults.pop("http500", None)
    xdo("key", "ctrl+n")
    wait(None, "createPlaylist", 2)

    faults["http500"] = ("getMusicDirectory", "dir2")
    click(*FOLDERS)
    wait(None, "getIndexes")
    click(480, 286)
    wait("dir2", "getMusicDirectory")
    failed = pixels(PAGE)
    faults.pop("http500", None)
    xdo("key", "alt+Left", "sleep", 0.35)
    click(480, 286)
    wait("dir2", "getMusicDirectory", 2)
    wait_for(lambda: pixels(PAGE) != failed, "The folder did not recover after HTTP 500.")

    xdo("key", "ctrl+l", "sleep", 0.35)
    wait_for(lambda: b"\xdc\x14\x8c" in pixels("120x80+370+210"), "The Browse genre tile did not render.")
    browse_view = pixels(PAGE)
    click(430, 240)
    wait_for(lambda: pixels(PAGE) != browse_view, "The Genre page did not open.")
    hero = pixels("400x40+360+68")
    assert any(hero[i] > 180 and hero[i + 1] < 40 and hero[i + 2] > 100 for i in range(0, len(hero), 3)), \
        "The Genre page header did not render."

    xdo("key", "ctrl+l")
    type_text("luna", 20)
    wait("ar0", "getArtistInfo2")
    xdo("key", "ctrl+l")
    type_text("moonlight", 20, 0.45)
    all_view = pixels(PAGE)
    assert not one_color(PAGE), "The main Search page did not render."
    click(720, 96)
    wait_for(lambda: pixels(PAGE) != all_view, "The Lyrics search tab did not open.")
    lyrics_hit = pixels(PAGE)
    xdo("key", "ctrl+l", "sleep", 0.2)
    type_text("zzznotfound", 20, 0.45)
    wait_for(lambda: pixels(PAGE) != lyrics_hit, "The Lyrics search did not show a matching hit.")

    quit_app()
    cache = Path(env["XDG_CACHE_HOME"]) / "navify"
    index_raw = (cache / "index").read_bytes()
    assert index_raw[:4] == b"NVX2", "The catalog index does not use the NVX2 header."
    raw_len = struct.unpack_from("<I", index_raw, 4)[0]
    assert len(zlib.decompress(index_raw[8:], -15)) == raw_len, "The NVX2 length header does not match."
    snap = json.loads(zlib.decompress((cache / "data").read_bytes(), -15))
    assert isinstance(snap, list) and len(snap) == 2 and snap[0] == "local" and "home" in snap[1], \
        f"The data snapshot is not a valid tuple snapshot: {type(snap)}"


def case_snapshot():
    server_config["native"] = True
    settings.update(plays=True, sorts={"liked": 1})
    favorites[:] = [dict(BROWSE_SONGS[i], starred="2025-01-01") for i in (1, 0, 2)]
    BROWSE_SONGS[0].update(playCount=7, playDate="2026-01-01T00:00:00Z")
    src = Path(tmp) / "browse/navify"
    dst = Path(env["XDG_CACHE_HOME"]) / "navify"
    shutil.copytree(src, dst)
    yield
    wait(None, "getScanStatus")
    time.sleep(0.5)
    assert not any(m == "search3" for m, _ in requests), f"Warm NVX2 reload rebuilt the catalog: {requests}"
    xdo("key", "ctrl+l")
    type_text("moonlight", 20, 0.45)
    assert ("search3", "moonlight") not in requests, "Warm NVX2 catalog did not answer local search."
    found_view = pixels(PAGE)
    xdo("key", "ctrl+l", "sleep", 0.2)
    type_text("zzznotfound", 20, 0.45)
    wait_for(lambda: pixels(PAGE) != found_view, "Warm NVX2 local search did not return a match.")
    xdo("key", "Escape", "alt+shift+s", "sleep", 0.5)
    player = media_player()

    def first_song(title, reason, top=551):
        double_click(488, top)
        wait_for(lambda: media_property(player, "Metadata").get("xesam:title") == title, reason)

    first_song("Midnight Echo", "The app did not use the saved sort by title.")
    click(1056, 489)
    first_song("Moonlight Intro", "The sort by plays used old counts.")
    click(*PLAYLIST)
    wait("mix", "getPlaylist")
    time.sleep(0.5)
    first_song("Favorite 0", "The sort of Liked Songs changed a different playlist.", 595)
    for text in ("album", "luna"):
        xdo("key", "ctrl+k", "sleep", 0.3)
        type_text(text, 20, 0.4)
        xdo("key", "Return", "sleep", 0.6)
    assert ("getAlbum", "recent0") not in requests, "The search did not use the new plays of the album."
    wait("ar0", "getArtistInfo2")
    scroll(20)
    wait_for(lambda: b"\xff\xff\xff" in pixels("60x16+378+577"), "The artist page did not show the plays.")
    quit_app()
    assert json.loads(config.read_text())["settings"]["sorts"] == {"liked": 23}
    settings.update(plays=False, sorts={})


def case_tray():
    global watcher
    bus.request_name("org.freedesktop.Notifications")
    notes = Notes(bus, "/org/freedesktop/Notifications")
    songs = [dict(id=f"s{i}", title=f"Song {i}", duration=120, artist="<A> & B") for i in range(1, 5)]
    server.queue = dict(entry=songs, current="s1", position=0)
    env["XDG_CACHE_HOME"] = str(Path(tmp) / "tray cache")
    cover = Path(tmp) / "tray cache/navify/covers/local/s1-640"
    cover.parent.mkdir(parents=True, exist_ok=True)
    cover.write_bytes(icon_png)
    (cover.parent / "colors").write_text("s1 ff0000\n")
    settings.update(tray=True, notify=True)
    yield
    wait("s1", "stream")
    watcher = Watcher()
    player = media_player()

    def metadata():
        return media_property(player, "Metadata")

    wait_for(lambda: metadata().get("mpris:artUrl") == cover.as_uri(), metadata)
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

    set_position(player, 30)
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
    assert notes.body == "&lt;A&gt; &amp; B", notes.body
    Notes.markup = "actions"
    player.Previous(dbus_interface=PLAYER)
    wait("s3", "stream")
    settle()
    assert notes.body == "<A> & B", notes.body
    player.Next(dbus_interface=PLAYER)
    settle()
    assert not media_property(player, "CanGoNext")
    changes.remove()
    select(5)
    assert app.wait(timeout=10) == 0


def case_show():
    global watcher, win
    artists = [dict(id="ar1", name="Artist")]
    server.queue["entry"] = [dict(id=f"s{i}", title=f"Song {i}", duration=120, artists=artists) for i in range(60)]
    lists.update({f"p{i}": dict(name=f"List {i}", public=False) for i in range(40)})
    settings.update(tray=True, notify=False, smooth=True)
    yield
    page, queue = "1272x640+8+64", "300x560+952+140"
    wait("newest0")
    xdo("key", "alt+shift+q")
    wait("s8")
    time.sleep(1)
    top = pixels(queue)
    xdo("mousemove", 1100, 540, "click", "--repeat", 6, "--delay", 55, 5, *PARK, "sleep", 0.5)
    assert pixels(queue) != top, "The queue did not scroll."
    xdo("key", "alt+shift+j", "sleep", 0.5, "key", "alt+shift+q")
    wait_pixels(queue, top)
    xdo("key", "alt+shift+j", "sleep", 0.5)
    playing = pixels(queue)
    xdo("mousemove", 1100, 540, "click", 5, *PARK, "sleep", 0.5)
    assert pixels(queue) != playing, "The Now playing panel did not scroll."
    playing = pixels(queue)
    click(1252, 756)
    xdo("sleep", 0.5, "key", "Escape")
    wait_pixels(queue, playing)
    xdo("key", "alt+shift+q", "sleep", 0.5)
    xdo("key", "ctrl+comma", "sleep", 1, "mousemove", 600, 540, "click", "--repeat", 10, "--delay", 55, 5,
        *PARK, "sleep", 0.5)
    form = pixels(page)
    click(1252, 756)
    xdo("sleep", 0.5, "key", "Escape")
    wait_pixels(page, form)
    xdo("key", "alt+Left", "sleep", 0.5)
    for left, steps in [(140, 1), (700, 14), (1100, 16)]:
        xdo("mousemove", left, 540, "click", "--repeat", steps, "--delay", 55, 5)
    xdo(*PARK)
    needed = ("mix", *(f"random{i}" for i in range(3)), *(f"p{i}" for i in range(6)), *(f"s{i}" for i in range(51, 60)))
    wait_for(lambda: all(("getCoverArt", k) in requests for k in needed), lambda: requests[-12:], 10)
    shown = stable_pixels(page)
    click(1252, 756)
    wait_for(lambda: pixels(page) != shown, "The full screen view did not open.", step=0.1)
    full = stable_pixels(page)
    xdo("key", "95")
    wait_for(lambda: pixels(page) != full, "F11 did not close the full screen view.", step=0.1)
    wait_pixels(page, shown)
    xdo("key", "95")
    wait_for(lambda: pixels(page) != shown, "F11 did not open the full screen view.", step=0.1)
    xdo("key", "Escape")
    wait_pixels(page, shown)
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
        assert sp.run(["xdotool", "search", "--onlyvisible", "--pid", str(app.pid)],
                      stdout=sp.DEVNULL).returncode, "The window did not close."
        icon.Activate(1, 1, dbus_interface=TRAY_ICON)
        win = find_window(app)
        xdo("windowfocus", "--sync", win)
        wait_pixels(page, shown)
        names = [p.read_text() for p in Path(f"/proc/{app.pid}/task").glob("*/comm")]
        threads.append(names.count("navify\n"))
    assert threads[0] == threads[1], f"Each new window keeps one more thread: {threads}"
    event, messages = (ctypes.c_long * 24)(), []
    while x11.XPending(display):
        x11.XNextEvent(display, event)
        messages.append((event[0] & 0xFFFFFFFF, event[5], event[7], *event[8:10]))
    assert messages.count((33, state, 1, *maximized)) == 2, f"The window is not maximized again. {messages}"
    for left in (312, 948):
        xdo("mousemove", left, 400, "mousedown", 1, "sleep", 0.1, "mousemove", left + 1, 400, "sleep", 0.1,
            "mousemove", left, 400, "sleep", 0.1, "mouseup", 1, *PARK)
        wait_pixels(page, shown)
    xdo("mousemove", 312, 400, "sleep", 0.2, "mousedown", 1, "sleep", 0.2, "mousemove", 330, 400,
        "sleep", 0.2, "mouseup", 1, "mousemove", 360, 400, "mousemove", 370, 400, "sleep", 0.3)
    watcher.stop()
    watcher = None
    xdo("key", "ctrl+s", "key", "ctrl+r", "sleep", 0.3)
    quit_app()
    saved = json.loads(config.read_text())["settings"]
    assert saved["panels"][0] > 300 and saved["panels"][1] == 320, saved["panels"]
    assert saved["shuffle"] and saved["repeat"] == 1, "The app did not keep shuffle and repeat."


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
    yield
    wait(None, "getPlayQueue")
    player = media_player()

    def wait_heard(song, second):
        def reached():
            return any(k == song and end >= second for _, spans in heard()[-1:] for k, _, end in spans[-1:])

        wait_for(reached, lambda: (song, second, heard()), 15, 0.02)
        return heard()

    xdo("key", "space")
    song, start, _ = wait_heard("x", 1)[0][1][0]
    assert song == "x" and start < 0.02
    xdo("key", "--delay", 30, "shift+Right", "shift+Right", "shift+Left", "shift+Right")
    wait_heard("x", 11.5)
    xdo("key", "ctrl+Right")
    wait_heard("y", 1)
    for _ in range(2):
        xdo("key", "space", "sleep", 0.3, "key", "space", "sleep", 0.8)
    set_position(player, 11.2)
    xdo("sleep", 0.4, "key", "space", "sleep", 0.3, "key", "space")
    spans = [span for _, file in wait_heard("z", 1) for span in file]
    (*_, end), (song, start, _) = spans[-2:]
    assert end > 11.98 and start < 0.02, f"The end of a song is lost: {spans}"
    assert all(lead < 0.3 for lead, _ in heard()[1:]), f"The output starts late: {heard()}"

    wait_heard("z", 5)
    xdo("key", "ctrl+r")
    set_position(player, 18.5)
    wait_heard("z", 19.2)
    xdo("key", "ctrl+r", "sleep", 1.5)
    (*_, end), (song, start, _) = heard()[-1][1][-2:]
    assert song == "z" and start < 0.02 and end > 19.98, f"The old next song plays: {heard()}"
    faults["stall", "z"] = 17 * 352800
    set_position(player, 18)
    time.sleep(0.5)
    set_position(player, 2)
    wait_heard("z", 3)

    faults["plain"] = True
    xdo("key", "ctrl+Left", "sleep", 0.5, "key", "ctrl+Left", "sleep", 0.8, "key", "ctrl+Left")
    wait_heard("x", 0.5)
    set_position(player, 4)
    time.sleep(0.1)
    set_position(player, 8)
    wait_heard("x", 8.5)
    opens.clear()
    xdo("key", "space", "sleep", 0.5, "key", "space")
    wait_heard("x", 10)
    assert len(opens) == 1, f"A resume opens the stream again: {opens}"

    faults.clear()
    xdo("key", "ctrl+r", "key", "--delay", 30, "ctrl+Right", "ctrl+Right")
    wait_heard("z", 1)
    set_position(player, 18.5)
    wait_heard("z", 19.65)
    xdo("key", "ctrl+r", "sleep", 1.5)
    spans = heard()[-1][1]
    assert len(spans) > 1 and spans[-2][0] == "z" and spans[-2][2] > 19.98 and spans[-1][1] < 0.02, \
        f"A late next song has a gap: {heard()}"
    for path in Path(tmp).glob("*.raw"):
        body = path.read_bytes()
        runs = [(k, len(list(v))) for k, v in groupby(array("f", body[:len(body) // 4 * 4])[1::96], bool)]
        starts = [n for (_, gap), (k, n) in pairwise(runs[:-1]) if k and gap > 40]
        assert all(n >= 45 for n in starts), f"The sound stops immediately after its start: {runs}"


def case_pause():
    for key in "uvwxy":
        sounds[key] = wav_header(1, 8000, 16, 32000) + bytes(32000)
        server.queue["entry"].append(dict(id=key, title=key, duration=1, suffix="wav"))
    server.queue["entry"][-1]["duration"] = 0.002
    settings.update(repeat=1, scrobble=True)
    server_config["native"] = True
    complete.set()
    yield
    wait(None, "getPlayQueue")
    time.sleep(1)
    lists_before = requests.count(("album", None))
    player = media_player()
    for wait_time in range(12):
        player.Play(dbus_interface=PLAYER)
        time.sleep(0.2 + wait_time / 50)
        player.Pause(dbus_interface=PLAYER)
        time.sleep(0.3)
        state = str(media_property(player, "PlaybackStatus"))
        assert state == "Paused", f"The end of a song started the music again after pause {wait_time + 1}."
    player.Play(dbus_interface=PLAYER)
    wait_for(lambda: media_property(player, "PlaybackStatus") == "Playing", "Playback did not start again.")
    wait("y", "played")
    wait_for(lambda: requests.count(("album", None)) >= lists_before + 2,
             "The home page did not load the played albums again.")
    settings.update(repeat=0, scrobble=False)


def check_corrupt_config(binary, name, content, mode=0o600):
    global app, win
    corrupt_dir = Path(tmp) / name
    corrupt_cfg = corrupt_dir / "navify/config.json"
    corrupt_cfg.parent.mkdir(parents=True)
    corrupt_cfg.write_bytes(content)
    corrupt_cfg.chmod(mode)
    local_env = {**env, "XDG_CONFIG_HOME": str(corrupt_dir), "XDG_CACHE_HOME": str(corrupt_dir),
                 "XDG_DATA_HOME": str(corrupt_dir), "ALSA_CONFIG_PATH": str(root / "tests/null.conf")}
    local_env["TMPDIR"] = str(corrupt_dir)
    other = corrupt_dir / "other file"
    other.write_text("keep")
    plant = 'mkdir "$TMPDIR/navify-fc-$$"; ln -s "$1" "$TMPDIR/navify-fc-$$/fonts.conf"; exec "$0"'
    cmd = ["sh", "-c", plant, binary, str(other)]
    with tempfile.TemporaryFile() as log, sp.Popen(cmd, env=local_env, stderr=log) as app:
        try:
            win = find_window(app)
            xdo("windowfocus", "--sync", win)
            assert other.read_text() == "keep", "The app wrote through a link in the temporary folder."
            bak = corrupt_dir / "navify/config.json.bak"
            wait_for(bak.exists, f"The app did not keep a copy of the config file ({name}).")
            bak.chmod(0o600)
            assert bak.read_bytes() == content
            quit_app()
        finally:
            if app.poll() is None:
                app.kill()
        log.seek(0)
        errors = log.read().decode(errors="replace")
        assert "panicked at" not in errors, errors


def check_config_recovery(binary):
    global app, win
    check_corrupt_config(binary, "corrupt", b"{corrupt")
    check_corrupt_config(binary, "not text", b'{"active": "\xff"}')
    check_corrupt_config(binary, "not readable", b"{}", 0)

    bad_dir = Path(tmp) / "sanitized"
    bad_cfg = bad_dir / "navify/config.json"
    bad_cfg.parent.mkdir(parents=True)
    local_server = dict(id="local", url=f"http://127.0.0.1:{server.server_port}", ext=["songLyrics"])
    bad_server = dict(id="bad", name="Bad", url="ftp://bad", user="x")
    bad_settings = dict(
        queue_sync=False, scrobble=False, banners=False, smooth=False,
        volume=9.0, preamp_db=99.0, seek_secs=0.0, repeat=9,
        transcode_max_bitrate=777, replaygain="bogus",
        panels=[10.0, 9999.0], window=[50.0, 50.0],
    )
    bad_cfg.write_text(json.dumps(dict(servers=[local_server, bad_server], active="local", settings=bad_settings)))
    server.case = "sanitized"
    server.queue = dict(entry=[])
    refresh.set()
    restore.set()
    requests.clear()
    faults.clear()
    local_env = {**env, "XDG_CONFIG_HOME": str(bad_dir), "XDG_CACHE_HOME": str(bad_dir),
                 "XDG_DATA_HOME": str(bad_dir), "ALSA_CONFIG_PATH": str(root / "tests/null.conf")}
    with tempfile.TemporaryFile() as log, sp.Popen([binary], env=local_env, stderr=log) as app:
        try:
            win = find_window(app)
            xdo("windowfocus", "--sync", win)
            wait(None, "getStarred2")
            quit_app()
        finally:
            for gate in (refresh, complete, audio, restore, accept):
                gate.set()
            if app.poll() is None:
                app.kill()
        log.seek(0)
        errors = log.read().decode(errors="replace")
        assert "panicked at" not in errors, errors
    saved = json.loads(bad_cfg.read_text())
    assert [s["id"] for s in saved["servers"]] == ["local"], saved["servers"]
    s = saved["settings"]
    assert s["volume"] == 1.0 and s["preamp_db"] == 15.0 and s["seek_secs"] == 1.0, s
    assert s["repeat"] == 2 and s["transcode_max_bitrate"] == 0 and s["replaygain"] == "track", s
    assert s["panels"] == [280.0, 420.0], s["panels"]
    assert s["window"][0] >= 400.0 and s["window"][1] >= 400.0, s["window"]


def save_config(servers):
    config.write_text(json.dumps(dict(servers=servers, active="local", settings=settings)))


def prepare(case):
    server.case = case
    server.queue = dict(entry=[])
    for gate in (refresh, complete, loading, audio, accept, replied):
        gate.clear()
    restore.set()
    for seen in (requests, saves, writes, edits, removals, covers, pages, lists, faults):
        seen.clear()
    lists["mix"] = dict(name="Mix", public=False)
    extensions[:] = ["songLyrics"]
    first_run = case in ("cold", "warm")
    if not first_run:
        refresh.set()
        favorites.clear()
        folder = str(Path(tmp) / case)
        env.update(XDG_CACHE_HOME=folder, XDG_DATA_HOME=folder,
                   ALSA_CONFIG_PATH=str(root / "tests/null.conf"),
                   DBUS_SESSION_BUS_ADDRESS=os.environ["DBUS_SESSION_BUS_ADDRESS"])
        settings.update(lyrics_align=0, lyrics_search=False, smooth=False, zoom=1.0, tray=False, notify=False,
                        banners=False)
        server_config.update(user="test user", ext=extensions, native=False, jwt="old")
    steps = globals()[f"case_{case.split()[0]}"]()
    next(steps)
    if not first_run:
        other = dict(id="other", name="Other", url=server_config["url"], user="other")
        save_config([server_config, other])
    return steps


def run_decorations(binary):
    global app, win, bus
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    name = dbus.service.BusName("org.freedesktop.portal.Desktop", bus)
    portal = Portal(name, "/org/freedesktop/portal/desktop")
    loop = GLib.MainLoop()
    thread = threading.Thread(target=loop.run)
    with tempfile.TemporaryDirectory() as tmp:
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(("NAVIFY", "NAVIDROME", "WAYLAND_", "WINIT_", "ICED_", "WGPU_"))}
        env.update(XDG_RUNTIME_DIR=tmp, XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp, XDG_DATA_HOME=tmp,
                   LIBGL_ALWAYS_SOFTWARE="1", ALSA_CONFIG_PATH=str(root / "tests/null.conf"))
        cmd = ["weston", "--backend=x11-backend.so", "--socket=frame", "--idle-time=0",
               "--no-config", "--width=1360", "--height=920"]
        with sp.Popen(cmd, env=env, stderr=sp.DEVNULL) as weston:
            thread.start()
            try:
                win = xdo("search", "--sync", "--onlyvisible", "--class", "Weston").splitlines()[0]
                xdo("windowfocus", "--sync", win, *PARK, "sleep", 0.5)
                env["WAYLAND_DISPLAY"] = "frame"

                def header_rgb(r, g, b):
                    offset = pixels("1360x920+0+0").find(bytes([r, g, b]) * 400)
                    return (-1, -1) if offset < 0 else divmod(offset // 3, 1360)

                def header(value):
                    return header_rgb(value, value, value)

                def header_box_rgb(y, r, g, b):
                    strip = pixels(f"1360x36+0+{y}")
                    px = bytes([r, g, b]) * 3
                    rows = [strip[row * 1360 * 3:(row + 1) * 1360 * 3] for row in range(36)]
                    bot = max(row for row, data in enumerate(rows) if bytes([r, g, b]) * 400 in data)
                    xs = [i for i in range(1360) if rows[bot][i * 3:i * 3 + 3] == bytes([r, g, b])]
                    return xs[0], xs[-1], max(0, bot - 16), rows

                def header_box(y, value):
                    return header_box_rgb(y, value, value, value)

                def check_buttons(y, value, btn, on_left):
                    left, right, mid_r, rows = header_box(y, value)
                    mid = rows[mid_r]
                    want = bytes([btn]) * 3
                    has_left = want in mid[(left + 5) * 3:(left + 115) * 3]
                    has_right = want in mid[(right - 115) * 3:(right - 5) * 3]
                    assert has_left == on_left and has_right != on_left, (
                        f"Unexpected button side: left={has_left} right={has_right} expected_left={on_left}"
                    )
                    return left, right

                def circle_png(size, rgb):
                    def chunk(tag, data):
                        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
                        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

                    cx = (size - 1) / 2.0
                    rad = size * 0.44
                    raw = bytearray()
                    for py in range(size):
                        raw.append(0)
                        for px in range(size):
                            d = ((px - cx) ** 2 + (py - cx) ** 2) ** 0.5
                            a = max(0, min(255, int(round((rad + 0.5 - d) * 255))))
                            raw.extend((rgb[0], rgb[1], rgb[2], a))
                    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
                    return (b"\x89PNG\r\n\x1a\n"
                            + chunk(b"IHDR", ihdr)
                            + chunk(b"IDAT", zlib.compress(bytes(raw)))
                            + chunk(b"IEND", b""))

                gtk = Path(tmp) / "gtk-4.0/settings.ini"
                gtk.parent.mkdir()
                gtk.write_text("[Settings]\ngtk-application-prefer-dark-theme=1\n")
                portal.scheme = 2
                portal.layout = "appmenu:minimize,maximize,close"
                portal.font = "Cantarell Bold 11"
                with sp.Popen([binary], env=env) as app:
                    try:
                        wait_for(lambda: header(235)[0] >= 0, "The title bar did not start light.")
                        y, _ = header(235)
                        left, right = check_buttons(y, 235, 216, on_left=False)
                        xdo("mousemove", right - 52, y + 17, "mousedown", 1, "sleep", 0.2,
                            "mousemove", right - 20, y + 17, "sleep", 0.2, "mouseup", 1, "sleep", 0.5)
                        assert app.poll() is None, "A press on another button closed the window."
                        for scheme, value in ((0, 48), (2, 235), (1, 48)):
                            portal.SettingChanged(portal.space, "color-scheme", dbus.UInt32(scheme))
                            bus.flush()
                            wait_for(lambda: header(value)[0] >= 0,
                                     f"The title bar did not change for color scheme {scheme}.")
                        click(left + 300, y + 120)
                        xdo("key", "ctrl+q")
                        assert app.wait(timeout=3) == 0
                        wait_for(lambda: header(48)[0] < 0, "The previous window did not clear.")
                    finally:
                        if app.poll() is None:
                            app.kill()

                portal.scheme = 1
                portal.layout = "close,minimize,maximize:appmenu"
                portal.font = "DejaVu Sans Bold 11"
                with tempfile.TemporaryFile() as wlog:
                    wenv = dict(env, WAYLAND_DEBUG="client")
                    with sp.Popen([binary], env=wenv, stderr=wlog) as app:
                        try:
                            wait_for(lambda: header(48)[0] >= 0, "The title bar is not dark.")
                            y, x = header(48)
                            left, _ = check_buttons(y, 48, 69, on_left=True)
                            portal.SettingChanged(portal.space, "color-scheme", dbus.UInt32(2))
                            bus.flush()
                            wait_for(lambda: header(235)[0] >= 0, "The title bar did not change to light.")
                            y, x = header(235)
                            double_click(x + 200, y + 16)
                            wait_for(lambda: header_box(header(235)[0], 235)[0] < left,
                                     "The title bar did not maximize the window.")
                            my, _ = header(235)
                            _, _, mid_r, _ = header_box(my, 235)
                            click(91, my + mid_r)
                            wait_for(lambda: header_box(header(235)[0], 235)[0] >= left,
                                     "The title bar did not restore the window.")
                            ry, _ = header(235)
                            click(20, 16)
                            wait_for(lambda: header(250)[0] >= 0,
                                     "The title bar did not update on deactivation.")
                            click(left + 300, ry + 16)
                            wait_for(lambda: header(235)[0] >= 0,
                                     "The title bar did not update on reactivation.")
                            click(left + 300, ry + 120)
                            xdo("key", "ctrl+q")
                            assert app.wait(timeout=3) == 0
                            wait_for(lambda: header(235)[0] < 0, "The previous window did not clear.")
                        finally:
                            if app.poll() is None:
                                app.kill()
                    wlog.seek(0)
                    trace = wlog.read().decode(errors="replace")
                    m = re.search(
                        r"xdg_wm_base([@#])\d+\.get_xdg_surface\(new id xdg_surface[@#](\d+), wl_surface[@#](\d+)\)",
                        trace,
                    )
                    assert m, f"Could not find the xdg_surface creation in WAYLAND_DEBUG: {trace[:400]!r}"
                    sep, xdg_id, surf_id = m.groups()
                    acks = syncs = 0
                    pending = []
                    for line in trace.splitlines():
                        if f"xdg_surface{sep}{xdg_id}.ack_configure(" in line:
                            acks += 1
                            pending.append(line.strip())
                        elif ".set_sync()" in line:
                            syncs += 1
                            pending.append(line.strip())
                        elif f"wl_surface{sep}{surf_id}.commit()" in line:
                            pending.clear()
                    assert acks >= 4 and syncs >= 5, f"Too few Wayland configure events: acks={acks}, syncs={syncs}"
                    assert not pending, f"Uncommitted Wayland configure or sync: {pending}"

                ws_cfg = Path(tmp) / "whitesur"
                ws_assets = ws_cfg / "gtk-4.0/assets"
                ws_assets.mkdir(parents=True)
                for name, rgb in (
                    ("close", (255, 95, 86)),
                    ("close-hover", (224, 68, 62)),
                    ("min", (255, 189, 46)),
                    ("max", (39, 201, 63)),
                ):
                    (ws_assets / f"titlebutton-{name}.png").write_bytes(circle_png(16, rgb))
                    (ws_assets / f"titlebutton-{name}@2.png").write_bytes(circle_png(32, rgb))
                (ws_cfg / "gtk-4.0/colors.css").write_text(
                    "@define-color headerbar_bg_color #242434;\n"
                    "@define-color headerbar_backdrop_color #1c1c28;\n"
                    "@define-color headerbar_fg_color rgba(255, 255, 255, 0.90);\n"
                )
                (ws_cfg / "gtk-4.0/gtk.css").write_text(
                    '@import url("colors.css");\n'
                    "window.csd { border-radius: 12px; }\n"
                    "headerbar { background-color: @headerbar_bg_color; border-radius: 12px 12px 0 0; }\n"
                    "headerbar:backdrop { background-color: @headerbar_backdrop_color; }\n"
                    "windowcontrols > button.close {\n"
                    "  background-color: transparent;\n"
                    '  background-image: -gtk-scaled(url("assets/titlebutton-close.png"), url("assets/titlebutton-close@2.png"));\n'
                    "}\n"
                    "windowcontrols > button.close:hover {\n"
                    '  background-image: -gtk-scaled(url("assets/titlebutton-close-hover.png"), url("assets/titlebutton-close-hover@2.png"));\n'
                    "}\n"
                    "windowcontrols > button.minimize {\n"
                    "  background-color: transparent;\n"
                    '  background-image: -gtk-scaled(url("assets/titlebutton-min.png"), url("assets/titlebutton-min@2.png"));\n'
                    "}\n"
                    "windowcontrols > button.maximize {\n"
                    "  background-color: transparent;\n"
                    '  background-image: -gtk-scaled(url("assets/titlebutton-max.png"), url("assets/titlebutton-max@2.png"));\n'
                    "}\n"
                )
                portal.scheme = 1
                portal.layout = "close,minimize,maximize:appmenu"
                portal.font = "DejaVu Sans Bold 11"
                portal.gtk_theme = None
                ws_env = dict(env, XDG_CONFIG_HOME=str(ws_cfg))
                with sp.Popen([binary], env=ws_env) as app:
                    try:
                        wait_for(lambda: header_rgb(36, 36, 52)[0] >= 0,
                                 "The WhiteSur GTK4 header bar color did not render.")
                        y, _ = header_rgb(36, 36, 52)
                        left, _, mid_r, rows = header_box_rgb(y, 36, 36, 52)
                        mid = rows[mid_r][left * 3:(left + 120) * 3]
                        rx = mid.find(bytes([255, 95, 86]) * 4)
                        yx = mid.find(bytes([255, 189, 46]) * 4)
                        gx = mid.find(bytes([39, 201, 63]) * 4)
                        assert 0 <= rx < yx < gx, f"Missing left PNG traffic-light buttons: {(rx, yx, gx)}"
                        assert rows[0][left * 3:left * 3 + 3] != bytes([36, 36, 52]), "Top-left corner is not rounded."
                        click(20, 16)
                        wait_for(lambda: header_rgb(28, 28, 40)[0] >= 0,
                                 "The WhiteSur backdrop header bar color did not render.")
                        click(left + 300, y + 120)
                        xdo("key", "ctrl+q")
                        assert app.wait(timeout=3) == 0
                        wait_for(lambda: header_rgb(36, 36, 52)[0] < 0, "The previous window did not clear.")
                    finally:
                        if app.poll() is None:
                            app.kill()

                cat_cfg = Path(tmp) / "cat_cfg"
                cat_data = Path(tmp) / "cat_data"
                cat_dir = cat_data / "themes/CatppuccinTest/gtk-4.0"
                cat_cfg.mkdir(parents=True)
                cat_dir.mkdir(parents=True)
                (cat_dir / "gtk-dark.css").write_text(
                    "@define-color base_bg #1e1e2e;\n"
                    "@define-color headerbar_bg_color @base_bg;\n"
                    "@define-color headerbar_fg_color #cdd6f4;\n"
                    "headerbar { background-image: linear-gradient(#ff0000, #ff0000); }\n"
                    "headerbar button.titlebutton.minimize { background-color: #f9e2af; color: #1e1e2e; }\n"
                    "headerbar button.titlebutton.maximize { background-color: #a6e3a1; color: #1e1e2e; }\n"
                    "headerbar button.titlebutton.close { background-color: #f38ba8; color: #1e1e2e; }\n"
                )
                (cat_cfg / "gtk-4.0").mkdir()
                (cat_cfg / "gtk-4.0/gtk.css").write_text("headerbar { background-image: none; }\n")
                portal.scheme = 1
                portal.layout = "appmenu:minimize,maximize,close"
                portal.font = "DejaVu Sans Bold 11"
                portal.gtk_theme = "CatppuccinTest"
                cat_env = dict(env, XDG_CONFIG_HOME=str(cat_cfg), XDG_DATA_HOME=str(cat_data),
                               NAVIFY_USER="test", NAVIFY_PASS="pass")
                with (ThreadingHTTPServer(("127.0.0.1", 0), Library) as srv,
                      sp.Popen([binary], env=dict(cat_env, NAVIFY_URL=f"http://127.0.0.1:{srv.server_port}")) as app):
                    srv.case = "wayland"
                    entry = [dict(id=i, title=t * 12, artist="A", duration=60)
                             for i, t in zip(RESTORED, "\uf000\uf001")]
                    srv.queue = dict(current=RESTORED[0], entry=entry)
                    audio.clear()
                    server_thread = threading.Thread(target=srv.serve_forever)
                    server_thread.start()
                    try:
                        wait_for(lambda: header_rgb(30, 30, 46)[0] >= 0,
                                 "The CSS theme header bar color did not render.")
                        y, _ = header_rgb(30, 30, 46)
                        left, right, mid_r, rows = header_box_rgb(y, 30, 30, 46)
                        mid = rows[mid_r][(right - 120) * 3:right * 3]
                        min_x = mid.find(bytes([249, 226, 175]) * 4)
                        max_x = mid.find(bytes([166, 227, 161]) * 4)
                        cls_x = mid.find(bytes([243, 139, 168]) * 4)
                        assert 0 <= min_x < max_x < cls_x, f"Missing right CSS-colored buttons: {(min_x, max_x, cls_x)}"
                        area = f"400x28+{(left + right) // 2 - 200}+{y + 3}"
                        player = media_player()
                        wait_for(lambda: "mpris:trackid" in media_property(player, "Metadata"),
                                 "The queue did not load.", 10)
                        titles = [pixels(area)]
                        for action in (player.Play, player.Next):
                            action(dbus_interface=PLAYER)
                            wait_for(lambda: pixels(area) not in titles,
                                     "The title bar does not show the characters of the song title.")
                            titles.append(pixels(area))
                        click(left + 300, y + 120)
                        xdo("key", "ctrl+q")
                        assert app.wait(timeout=3) == 0
                    finally:
                        audio.set()
                        if app.poll() is None:
                            app.kill()
                        srv.shutdown()
                        server_thread.join()
            finally:
                weston.terminate()
                loop.quit()
                thread.join()


def run_wayland(binary):
    global app, bus
    DBusGMainLoop(set_as_default=True)
    ThreadingHTTPServer.request_queue_size = 128
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Library) as srv:
        srv.case = "wayland"
        srv.queue = dict(entry=[])
        lists["mix"] = dict(name="Mix", public=False)
        for gate in (refresh, complete, restore):
            gate.set()
        thread = threading.Thread(target=srv.serve_forever)
        thread.start()
        runtime = Path(tmp) / "run"
        runtime.mkdir(mode=0o700)
        sock = runtime / "navify-wl"
        drop = ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "WINIT_UNIX_BACKEND")
        wenv = {k: v for k, v in os.environ.items() if k not in drop}
        wenv["XDG_RUNTIME_DIR"] = str(runtime)
        cmd = ["weston", "--backend=headless-backend.so", "--socket=navify-wl",
               "--idle-time=0", "--no-config", "--width=1280", "--height=800"]
        with tempfile.TemporaryFile() as wlog, sp.Popen(cmd, env=wenv, stdout=wlog, stderr=wlog) as weston:
            try:
                until = time.monotonic() + 10
                while not sock.exists():
                    assert weston.poll() is None and time.monotonic() < until, "weston did not create socket"
                    time.sleep(0.05)
                time.sleep(0.1)
                env = {k: v for k, v in wenv.items()
                       if not k.startswith(("NAVIFY", "NAVIDROME")) and k not in ("ICED_BACKEND", "WGPU_BACKEND")}
                env.update(
                    WAYLAND_DISPLAY="navify-wl",
                    XDG_CONFIG_HOME=tmp,
                    XDG_CACHE_HOME=tmp,
                    XDG_DATA_HOME=tmp,
                    ALSA_CONFIG_PATH=str(root / "tests/null.conf"),
                    NAVIFY_URL=f"http://127.0.0.1:{srv.server_port}",
                    NAVIFY_USER="test",
                    NAVIFY_PASS="pass",
                )
                bus = dbus.SessionBus()
                with tempfile.TemporaryFile() as log, sp.Popen([binary], env=env, stderr=log) as app:
                    try:
                        for method in ("ping", "login", "album", "getStarred2", "getArtists", "search3"):
                            wait(None, method)
                        wait("recent0")
                        wait_for(lambda: requests.count(("getCoverArt", "grid30")) >= 1,
                                 lambda: requests[-12:], 15)
                        time.sleep(0.5)
                        ticks = lambda: sum(map(int, Path(f"/proc/{app.pid}/stat").read_text().split()[13:15]))
                        start = ticks()
                        time.sleep(1)
                        assert ticks() - start <= 1, f"idle Wayland CPU ticks: {ticks() - start}"
                        media_player().Quit(dbus_interface="org.mpris.MediaPlayer2")
                        assert app.wait(timeout=10) == 0, f"exit code {app.returncode}"
                    except BaseException:
                        log.seek(0)
                        print(log.read().decode(errors="replace")[-3000:], file=sys.stderr)
                        raise
                    finally:
                        if app.poll() is None:
                            app.kill()
                            app.wait()
                    log.seek(0)
                    errors = log.read().decode(errors="replace")
                    assert not errors, f"unexpected stderr: {errors}"
            except BaseException:
                wlog.seek(0)
                print(wlog.read().decode(errors="replace")[-3000:], file=sys.stderr)
                raise
            finally:
                weston.terminate()
                try:
                    weston.wait(timeout=5)
                except sp.TimeoutExpired:
                    weston.kill()
                    weston.wait()
                srv.shutdown()
                thread.join()


SHARDS = (
    ("cold", "warm", "stale", "late", "expired", "native"),
    ("tray", "quick", "show", "library", "lyrics", "keys", "hover", "dialogs", "banner"),
    ("redraw 1.0", "quit", "clear", "move", "shuffle", "restore GET", "restore POST", "index", "resize", "renew", "recovery"),
    ("redraw 1.1", "browse", "snapshot", "pause", "sound"),
)
ALL_CASES = tuple(case for shard in SHARDS for case in shard)


def run_shards(binary, shards, jobs):
    child_env = {k: v for k, v in os.environ.items()
                 if k not in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET")}
    started = time.monotonic()
    pending = list(enumerate(shards, 1))
    active = {}
    done = queue.Queue()

    def launch(index, cases):
        cmd = ["dbus-run-session", "--", "xvfb-run", "-n", str(100 + index * 20), "-a", "-s",
               "-screen 0 1440x900x24", sys.executable, __file__, binary, "xvfb", *cases]
        t0 = time.monotonic()
        proc = sp.Popen(cmd, env=child_env, stdout=sp.PIPE, stderr=sp.STDOUT,
                        text=True, start_new_session=True)
        active[index] = proc

        def wait_proc():
            out, _ = proc.communicate()
            done.put((index, cases, proc.returncode, time.monotonic() - t0, out))

        threading.Thread(target=wait_proc, daemon=True).start()

    def stop_all():
        for proc in list(active.values()):
            if proc.poll() is None:
                with suppress(ProcessLookupError):
                    os.killpg(proc.pid, signal.SIGTERM)
        for proc in list(active.values()):
            try:
                proc.wait(timeout=3)
            except sp.TimeoutExpired:
                with suppress(ProcessLookupError):
                    os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()

    try:
        while pending or active:
            while pending and len(active) < jobs:
                launch(*pending.pop(0))
            index, cases, rc, elapsed, out = done.get()
            active.pop(index, None)
            status = "ok" if rc == 0 else f"failed (exit {rc})"
            print(f"[shard {index}/{len(shards)}] {status} in {elapsed:.1f}s: {', '.join(cases)}",
                  flush=True)
            if out.strip():
                print(out.rstrip(), file=sys.stderr if rc else sys.stdout, flush=True)
            if rc != 0:
                stop_all()
                sys.exit(rc)
    except KeyboardInterrupt:
        stop_all()
        sys.exit(130)
    total = sum(len(s) for s in shards)
    noun = "shard" if len(shards) == 1 else "shards"
    print(f"All {total} desktop cases passed in {time.monotonic() - started:.1f}s ({len(shards)} {noun}).",
          flush=True)


if len(sys.argv) < 2:
    sys.exit(__doc__)
binary, rest = sys.argv[1], sys.argv[2:]
if rest == ["--wayland"]:
    os.execvp("dbus-run-session", ["dbus-run-session", "--", "xvfb-run", "-a", "-s",
              "-screen 0 1440x960x24", sys.executable, __file__, binary, "wayland"])
if rest == ["wayland"]:
    run_wayland(binary)
    run_decorations(binary)
    sys.exit(0)
if not rest or rest[0] != "xvfb":
    jobs = min(len(SHARDS), os.cpu_count() or 1)
    cases = []
    i = 0
    while i < len(rest):
        arg = rest[i]
        if arg == "--jobs" and i + 1 < len(rest):
            jobs = max(1, int(rest[i + 1]))
            i += 2
        elif arg.startswith("--jobs="):
            jobs = max(1, int(arg.split("=", 1)[1]))
            i += 1
        elif arg.startswith("-"):
            sys.exit(__doc__)
        else:
            cases.append(arg)
            i += 1
    check_icon_fonts()
    shards = (tuple(cases),) if cases else SHARDS
    run_shards(binary, shards, min(jobs, len(shards)))
    sys.exit(0)
selected = tuple(rest[1:]) if len(rest) > 1 else ALL_CASES

DBusGMainLoop(set_as_default=True)
ThreadingHTTPServer.request_queue_size = 128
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
                   ICED_BACKEND="tiny-skia", ALSA_CONFIG_PATH=str(root / "tests/null.conf"))
        bus = dbus.SessionBus()
        watcher = None
        for case in selected:
            case_start = time.monotonic()
            if case == "recovery":
                check_config_recovery(binary)
                print(f"  {case}: {time.monotonic() - case_start:.1f}s")
                continue
            steps = prepare(case)
            with tempfile.TemporaryFile() as log, sp.Popen([binary], env=env, stderr=log) as app:
                try:
                    win = find_window(app)
                    xdo("windowfocus", "--sync", win)
                    next(steps, None)
                    if app.poll() is None:
                        quit_app()
                    assert app.returncode == 0
                except BaseException:
                    log.seek(0)
                    print(f"Case '{case}' failed.", file=sys.stderr)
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
            print(f"  {case}: {time.monotonic() - case_start:.1f}s")
    finally:
        if watcher:
            watcher.stop()
        reject.set()
        server.shutdown()
        thread.join()
