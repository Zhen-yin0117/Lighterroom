# LighterRoom

English · [中文](README.md)

**A free little helper that makes Lightroom Classic nicer to use.**

LighterRoom is a free, open-source desktop app that works alongside Adobe Lightroom Classic. It doesn't replace Lightroom. It takes over the repetitive chores you do every day: importing, picking keepers, and exporting images for social media.

> This project is not affiliated with Adobe and is not an Adobe product.

---

## What it does

### 📂 Drop a folder, start editing

Drag a folder of photos onto LighterRoom's small window. Lightroom imports it with no confirmation dialog and opens it in the Develop module.

Added a few new shots to a folder you already edited? Just drop it again. Photos already in Lightroom aren't imported twice, and the Library shows the whole folder, not just the "Previous Import" with the new shots.

### 👀 Folders that keep themselves in sync

Set the folder you're working in to "watch". Whenever new photos land there, whether copied in or exported from another app, Lightroom quietly imports them in the background without pulling you away from the photo you're editing.

Handy for tethered shooting, editing while you shoot, or round trips through Photoshop.

### ⚡ Pick your keepers before importing

Don't want to import hundreds of RAW files into Lightroom? Go through them in LighterRoom first:

- Paging is practically instant: hold an arrow key and fly through
- Press Space to zoom to 100% and check focus
- Rate, flag as pick or reject, and add color labels from the keyboard
- Send them to Lightroom in one click, with ratings and flags carried over exactly

Works with RAW files from Sony, Canon, Nikon, Fujifilm, Hasselblad, Olympus, Panasonic and other common cameras, plus JPG, PNG and WebP.

### 📤 Export once, get every social media size

Tick "LighterRoom Pipeline" in Lightroom's export window, and a single export gives you:

- **The original**, for your archive
- **Every platform's size**: 3:4, Instagram 4:5, Reels / TikTok 9:16, 1:1… cropped to fit, or padded with white or a blurred background so nothing is cut off
- **A version with a camera-info frame**: camera, lens, focal length, aperture, shutter speed, ISO and your signature, printed neatly under the photo. Three frame styles are built in (Classic White, Darkroom, Polaroid), and you can import your own SVG designs
- **File size control**: set a limit per output (say 5 MB), and LighterRoom keeps the best quality that stays under it, so platforms are less likely to recompress your photos

When everything's done you get a system notification; click "Open folder" under Recent exports to see the results.

### 🧰 Small comforts

- Lives in the menu bar (system tray on Windows), out of your way
- One-click install of the Lightroom plug-in, with update reminders
- English and Chinese interface
- One-click diagnostics file for bug reports, with your user name and photo file names hidden
- A neutral dark gray interface that won't throw off your sense of color

---

## Install

1. Download the latest version from [Releases](../../releases):
   - macOS: `.dmg`
   - Windows: `.msi` or `.exe`
2. Open LighterRoom and click "Install plug-in" under Settings & Diagnostics.
3. Restart Lightroom Classic.

Requires **Lightroom Classic 12 or later**.

### macOS says the app is "damaged" or "from an unidentified developer"?

The app isn't signed with a paid Apple developer certificate, so macOS may block it the first time. After moving it to your Applications folder, open Terminal, paste this line and press Return:

```bash
xattr -cr /Applications/LighterRoom.app
```

It will open normally after that.

---

## Questions

**Will it change or delete my photos?**
Your original photos are never changed. The export pipeline has an option to "move the master to the Trash when everything is done": the intermediate file Lightroom exported is moved to the Trash (not deleted for good) only after every output was created successfully. If anything fails, it's kept.

**Does it need the internet?**
No. Everything happens on your computer; nothing is uploaded.

**Does it cost anything?**
No. It's free and open source.

---

## Disclaimer

LighterRoom is a personal open-source project with no connection to Adobe Inc. Adobe and Lightroom are trademarks of Adobe Inc. The software is provided "as is", without warranty of any kind; please back up your photos and Lightroom catalog.

## License

[MIT](LICENSE)

For developers: [Development notes](docs/development.md) · [Project spec](docs/SPEC.md) · [Architecture](docs/rfc/0001-architecture-and-ipc.md)
