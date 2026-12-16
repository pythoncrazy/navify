import json
import random
import sys
import time
import urllib.parse
import urllib.request

SERVER = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:4535"
LOGIN = {"u": "admin", "p": "adminpw", "v": "1.16.1", "c": "seed", "f": "json"}
PLAYLISTS = ["Focus", "Late Night Drive", "Morning Coffee", "Rainy Days", "Road Trip", "Sunday Reset"]
PLAYED = ["Frequencies", "Wild Weather", "Salt and Signal", "Glow Season", "Long Weekend"]


def call(method, **query):
    query = urllib.parse.urlencode({**LOGIN, **query}, doseq=True)
    with urllib.request.urlopen(f"{SERVER}/rest/{method}?{query}") as response:
        return json.load(response)["subsonic-response"]


rng = random.Random(3)
found = call("search3", query="", songCount=500, albumCount=0, artistCount=0)
songs = found["searchResult3"]["song"]
albums = {}
for song in songs:
    albums.setdefault(song["album"], []).append(song)
ids = [song["id"] for song in songs]
for name in PLAYLISTS:
    call("createPlaylist", name=name, songId=rng.sample(ids, 14))
call("star", id=rng.sample(ids, 23))
for name in PLAYED:
    for song in albums[name]:
        call("scrobble", id=song["id"], submission="true", time=int(time.time() * 1000))
        time.sleep(0.05)
for song in rng.sample(songs, 30):
    for _ in range(rng.randrange(1, 6)):
        call("scrobble", id=song["id"], submission="true")
queue = sorted(albums["Sunset Strip"], key=lambda song: song["track"])
call("savePlayQueue", id=[song["id"] for song in queue], current=queue[0]["id"], position=0)
print(len(songs), "songs", len(albums), "albums")
