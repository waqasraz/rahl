#!/usr/bin/env python3
"""Build the Raḥl feature video from X4 panel shots: 1920x1080, the screen
on the left, a caption on the right, a voice-over from macOS `say`.

    python3 tools/x4dev.py ...        shots into out/x4shots (docs/x4.md, "Developer USB")
    python3 tools/feature_video.py    -> out/video/rahl-features.mp4

Edit SCENES for another video: (shot, sideways, kicker, title, caption,
narration); a shot of None is a title card. Needs ffmpeg, Pillow, macOS.
"""
import os
import subprocess
import sys

from PIL import Image, ImageDraw, ImageFilter, ImageFont

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SHOTS = os.path.join(REPO, "out", "x4shots")
OUT = os.path.join(REPO, "out", "video")
W, H = 1920, 1080
BG = (246, 243, 236)
INK = (28, 28, 28)
SOFT = (110, 104, 96)
ACCENT = (120, 86, 40)
FONT = "/System/Library/Fonts/Avenir Next.ttc"
VOICE = "Daniel"


def font(size, bold=False):
    return ImageFont.truetype(FONT, size, index=2 if bold else 0)  # 2 = Demi Bold, 0 = Regular


# (shot, sideways?, kicker, title, body, narration)
SCENES = [
    (None, False, "", "Raḥl", "An offline Quran reader for e-ink.\nXteink X4 Pro and Classic, Kobo Mini and Glo HD.",
     "Rahl is an offline Quran reader for e-ink devices. Every frame in this video was captured from a real Xteink X4 Pro."),
    ("reading.png", False, "READING", "The Madinah Mushaf, crisp on e-ink",
     "604 pages, drawn with four tones of gray.\nThe header keeps count of today's goal.",
     "Pages are the Madinah Mushaf, drawn with four tones of gray. The line at the top keeps count of today's reading: seven of twenty pages."),
    ("first_left.png", True, "READING", "Sideways, for larger text",
     "Turn the reader on its side: the text is 71% larger, and each page becomes three screens.",
     "Turn the reader on its side, and the text grows by seventy percent. Each page becomes three screens."),
    ("progress_menu.png", False, "DAILY TRACKING", "A daily goal, counted for you",
     "Pick a goal in pages a day. A page counts when\nyou turn on from it after reading it.\nReview elsewhere still counts toward your days.",
     "Daily tracking. Set a goal in pages a day. The reader counts a page when you turn on from it, and reading anywhere for review still counts toward your day."),
    ("progress_view.png", False, "DAILY TRACKING", "Your khatam at a glance",
     "How far through the Quran, today's pages against\nthe goal, the day you'll finish at this pace,\nand the week's pages with your streak.",
     "Show my progress puts it all on one screen: how far through the khatam you are, today's pages against the goal, the day you will finish at this pace, and this week's pages with your streak of days in a row. It can also be the sleep screen."),
    ("memorize.png", False, "MEMORIZE", "Memorization, step by step",
     "Lessons, reviews the reader schedules,\nand a goal with a pace to keep.",
     "Memorize. Start a lesson, and the reader schedules the reviews for you, and keeps you on pace for a goal you choose."),
    ("map.png", False, "MEMORIZE", "The progress map",
     "Every surah of Juz Amma is a stone.\nReviews keep them dark; a ring marks what's next.",
     "The progress map shows every surah of Juz Amma as a stone. Reviews keep them dark, and a ring marks what comes next."),
    ("item.png", False, "MEMORIZE", "Each surah, your way",
     "Read it, start learning it, mark it as known,\nor review it with a listener.",
     "Open any surah to read it, start learning it, mark it as already known, or review it with a listener."),
    ("listen_slip.png", False, "MEMORIZE", "Review with a listener",
     "A parent or teacher listens,\nand taps any word that slips.",
     "In a listening review, a parent or teacher listens to the recitation, and taps any word that slips. Here, one word is boxed."),
    ("stamp.png", False, "MEMORIZE", "Then stamp it",
     "Confirm it memorized, or not yet.\nSlips are kept as words to watch\nin the next practice.",
     "Then stamp it: memorized, or not yet. The slips are kept as words to watch, boxed on the page at the next practice."),
    (None, False, "", "Raḥl", "Open source. Offline. Made for the Quran.\ngithub.com/waqasraz/rahl",
     "Rahl is open source, and works fully offline. Find it on GitHub."),
]


def wrap_lines(text):
    return text.split("\n")


def device(shot, sideways):
    """The panel shot in a simple device bezel."""
    img = Image.open(os.path.join(SHOTS, shot)).convert("RGB")
    # E-ink paper tint for white.
    paper = Image.new("RGB", img.size, (238, 236, 229))
    mask = img.convert("L").point(lambda v: 255 - v)
    img = Image.composite(Image.new("RGB", img.size, (22, 22, 22)), paper, mask)
    if sideways:
        target_w = 900
        scale = target_w / img.width
    else:
        target_h = 900
        scale = target_h / img.height
    img = img.resize((round(img.width * scale), round(img.height * scale)), Image.LANCZOS)
    pad = 34
    body = Image.new("RGBA", (img.width + 2 * pad, img.height + 2 * pad), (0, 0, 0, 0))
    d = ImageDraw.Draw(body)
    d.rounded_rectangle((0, 0, body.width - 1, body.height - 1), radius=42, fill=(48, 47, 45))
    body.paste(img, (pad, pad))
    return body


def frame(scene, path):
    shot, sideways, kicker, title, text, _ = scene
    im = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(im)
    if shot is None:
        d.text((W // 2, 430), title, font=font(150, True), fill=INK, anchor="mm")
        y = 560
        for ln in wrap_lines(text):
            d.text((W // 2, y), ln, font=font(44), fill=SOFT, anchor="mm")
            y += 64
        im.save(path)
        return
    dev = device(shot, sideways)
    shadow = Image.new("RGBA", (dev.width + 80, dev.height + 80), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle((40, 50, dev.width + 40, dev.height + 50), radius=42, fill=(0, 0, 0, 70))
    shadow = shadow.filter(ImageFilter.GaussianBlur(18))
    if sideways:
        x, y = 90, (H - dev.height) // 2
        tx = x + dev.width + 80
    else:
        x, y = 170, (H - dev.height) // 2
        tx = x + dev.width + 120
    im.paste(shadow, (x - 40, y - 40), shadow)
    im.paste(dev, (x, y), dev)
    ty = 360
    d.text((tx, ty), kicker, font=font(30, True), fill=ACCENT)
    ty += 56
    tf = font(60 if not sideways else 50, True)
    # Wrap the title to the space left.
    words, line, lines = title.split(), "", []
    for wd in words:
        t = (line + " " + wd).strip()
        if d.textlength(t, font=tf) > W - tx - 80 and line:
            lines.append(line)
            line = wd
        else:
            line = t
    lines.append(line)
    for ln in lines:
        d.text((tx, ty), ln, font=tf, fill=INK)
        ty += tf.size + 16
    ty += 24
    bf = font(36 if not sideways else 32)
    for para in wrap_lines(text):
        line = ""
        for wd in para.split():
            t = (line + " " + wd).strip()
            if d.textlength(t, font=bf) > W - tx - 70 and line:
                d.text((tx, ty), line, font=bf, fill=SOFT)
                ty += bf.size + 18
                line = wd
            else:
                line = t
        d.text((tx, ty), line, font=bf, fill=SOFT)
        ty += bf.size + 18
    im.save(path)


def duration(path):
    out = subprocess.check_output(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", path])
    return float(out)


def main():
    work = os.path.join(OUT, "work")
    os.makedirs(OUT, exist_ok=True)
    os.makedirs(work, exist_ok=True)
    segs = []
    for i, sc in enumerate(SCENES):
        png = os.path.join(work, "scene%02d.png" % i)
        aiff = os.path.join(work, "scene%02d.aiff" % i)
        seg = os.path.join(work, "scene%02d.mp4" % i)
        frame(sc, png)
        subprocess.check_call(["say", "-v", VOICE, "-r", "175", "-o", aiff, sc[5]])
        dur = duration(aiff) + 1.0
        fade = "fade=t=in:st=0:d=0.4,fade=t=out:st=%.2f:d=0.4" % (dur - 0.4)
        subprocess.check_call([
            "ffmpeg", "-y", "-v", "error", "-loop", "1", "-framerate", "30", "-i", png,
            "-i", aiff, "-af", "adelay=400|400,apad", "-t", "%.2f" % dur,
            "-vf", fade + ",format=yuv420p", "-c:v", "libx264", "-preset", "medium", "-crf", "18", "-tune", "stillimage",
            "-c:a", "aac", "-b:a", "160k", "-ar", "48000", "-ac", "2", seg])
        segs.append(seg)
        print("scene", i, "%.1f s" % dur)
    lst = os.path.join(work, "list.txt")
    with open(lst, "w") as f:
        for s in segs:
            f.write("file '%s'\n" % os.path.basename(s))  # beside the list: no path to quote
    out = os.path.join(OUT, "rahl-features.mp4")
    subprocess.check_call(["ffmpeg", "-y", "-v", "error", "-f", "concat", "-safe", "0", "-i", lst, "-c", "copy",
                           "-movflags", "+faststart", out])
    print("wrote", out, "%.1f s" % duration(out))


if __name__ == "__main__":
    sys.exit(main())
