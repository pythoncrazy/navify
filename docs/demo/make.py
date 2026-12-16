import os
import random
import shutil
import subprocess
import sys

MUSIC = sys.argv[1] if len(sys.argv) > 1 else "/tmp/demo/music"
FONTS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../assets/fonts")
TITLE_FONT, ARTIST_FONT = f"{FONTS}/Figtree-Black.ttf", f"{FONTS}/Figtree-Bold.ttf"
ARTISTS = {
    "Golden Hour Club": (["Long Weekend", "Sunset Strip"], ["e2742b", "3b4fd8"]),
    "Low Tide Radio": (["Frequencies", "Harbor Lights"], ["1fa2ff", "12d8fa"]),
    "Juniper Vale": (["Wild Weather", "Pine & Ember"], ["d6246e", "f29f58"]),
    "Coastal Static": (["Salt and Signal", "Paper Boats"], ["3aa76d", "e9c46a"]),
    "Neon Orchard": (["Glow Season", "Night Fruit"], ["8e2de2", "f000ff"]),
    "The Quiet Hours": (["Morning Light", "Slow Rooms"], ["283c86", "45a247"]),
    "Velvet Circuit": (["Analog Hearts", "Midnight Bus"], ["ff416c", "ff4b2b"]),
    "North Atlas": (["Open Roads", "Polar Days"], ["0f2027", "2c94b4"]),
}
WORDS = "Blue Paper Lanterns Echo Velvet Neon Coast Golden Satellite Morning Rain Glass River Silver Static Summer Window Quiet Ocean City Fade Wild Late Dream Signal Lights Drive Garden".split()
GENRES = ["Indie Pop", "Electronic", "Folk", "Ambient", "Rock"]
GRADIENTS = ["linear", "radial", "circular", "linear", "spiral"]


def ffmpeg(source, *options):
    start = ["ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi", "-i", source]
    subprocess.run([*start, *options], check=True)


def cover(path, artist, title, color0, color1, kind):
    title = title.replace(":", r"\:").replace("'", "")
    artist = artist.upper().replace("'", "")
    sun = "lt(hypot(X-300\\,Y-250)\\,130)"
    ring = "lt(abs(hypot(X-300\\,Y-270)-150)\\,7)+lt(abs(hypot(X-300\\,Y-270)-95)\\,5)"
    shapes = [
        "drawbox=x=0:y=400:w=600:h=200:color=black@0.2:t=fill,",
        f"format=yuv444p,geq=lum='if({ring}\\,min(255\\,lum(X\\,Y)+70)\\,lum(X\\,Y))'"
        ":cb='cb(X\\,Y)':cr='cr(X\\,Y)',",
        f"format=yuv444p,geq=lum='if({sun}\\,240\\,lum(X\\,Y))'"
        f":cb='if({sun}\\,128\\,cb(X\\,Y))':cr='if({sun}\\,128\\,cr(X\\,Y))',",
    ]
    filters = (
        f"{shapes[kind % 3]}"
        f"drawtext=fontfile={ARTIST_FONT}:text='{artist}'"
        ":fontcolor=white@0.9:fontsize=26:x=(w-tw)/2:y=36,"
        f"drawtext=fontfile={TITLE_FONT}:text='{title}'"
        ":fontcolor=white:fontsize=58:x=40:y=h-th-48"
    )
    gradient = GRADIENTS[kind % len(GRADIENTS)]
    source = (f"gradients=s=600x600:c0=0x{color0}:c1=0x{color1}"
              f":x0=0:y0=0:x1=600:y1=600:type={gradient}:seed={kind}")
    ffmpeg(source, "-vf", filters, "-frames:v", "1", "-q:v", "3", path)


def song(folder, seconds, **tags):
    metadata = [part for key, value in tags.items() for part in ("-metadata", f"{key}={value}")]
    path = f"{folder}/{tags['track']:02d} {tags['title']}.flac"
    ffmpeg("anullsrc=r=44100:cl=stereo", "-t", str(seconds), *metadata, path)


shutil.rmtree(MUSIC, ignore_errors=True)
os.makedirs(MUSIC)
rng = random.Random(7)
count = 0
for artist, (albums, colors) in ARTISTS.items():
    os.makedirs(f"{MUSIC}/{artist}")
    source = f"gradients=s=600x600:c0=0x{colors[1]}:c1=0x{colors[0]}:type=radial:seed={count}"
    ffmpeg(source, "-frames:v", "1", "-q:v", "3", f"{MUSIC}/{artist}/artist.jpg")
    for album, (color0, color1) in zip(albums, (colors, colors[::-1])):
        folder = f"{MUSIC}/{artist}/{album}"
        os.makedirs(folder)
        cover(f"{folder}/cover.jpg", artist, album, color0, color1, count)
        count += 1
        year = 2017 + rng.randrange(9)
        for track in range(1, rng.randrange(6, 10)):
            title = f"{rng.choice(WORDS)} {rng.choice(WORDS)}" if track > 1 else album
            seconds = rng.randrange(150, 290)
            song(folder, seconds, artist=artist, album_artist=artist, album=album, track=track,
                 title=title, date=year, genre=rng.choice(GENRES))
print("albums", count)
