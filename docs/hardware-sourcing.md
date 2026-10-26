# Hardware sourcing notes (2026-10-18)

Research into cheap e-ink devices that can run this app and be bulk-ordered
and branded. Prices are from marketplace search snippets on 2026-10-18 and
must be confirmed with the sellers; Alibaba product pages could not be
opened directly.

## The deciding question

Price matters less than **whether we can put our own software on the
device**. That splits the market into three tracks.

## Track 1 — ESP32 devices (our firmware runs as is)

| Option | Hardware | Indicative price | Notes |
|---|---|---|---|
| **Xteink white-label** | X4 Pro: ESP32-S3, 4.3" 800×480 (ED043WC3 class), touch, front light, microSD | $99 retail; X4 Classic $69; no bulk list published | Brand owner: Shenzhen Xiaohu Xingtong Technology Co., Ltd. Bulk / distribution: **business@xteink.com** (replies in 24–48 h). Units sold direct are unlocked; reseller units (AliExpress/Alibaba/Amazon) are often locked. Supply has been tight. Zero engineering: our target device. |
| **LilyGO T5-4.7 S3 (touch)** | ESP32-S3 board, 4.7" 960×540, 16 gray, GT911 touch, TF slot | ~$37 single unit (Alibaba, AliExpress, lilygo.cc) | Bare board: needs case + battery. LilyGO does bulk, no published tiers. Good second ESP32 target / pilot batch of 50–100. |
| **M5Stack PaperMono / PaperMono Lite** (added 2026-10-24) | ESP32-S3R8 (16 MB flash, 8 MB PSRAM), 3.97" **480×800** (~235 ppi, 4 gray), **SSD1677** controller, FT6336G **touch**, **front light**, 1150 mAh battery, microSD, A/B buttons + power, IMU, RTC, mic, buzzer, BLE. Standard adds LoRa (SX1262) + NFC | $55 Lite, $65 Standard. 101×61×7.95 mm, 74.7 g. Standard out of stock; limited batches, next batch said to be 2027 | Closest match to the X4 Pro on the market: same resolution, same tone count, same controller family as early X4 units. Our 480×800 layout and 4-tone output apply as they are. M5Stack is reported to be porting CrossPoint. Lite is the right variant (we need neither LoRa nor NFC). |
| **M5Stack PaperDIY** (added 2026-10-24) | ESP32-S3-WROOM-1-N16R8 (16 MB flash, 8 MB PSRAM), 4.7" 960×540 ED047TC1 (~234 ppi, **16 gray**), microSD, USB-C, 140 mAh battery, 2 user buttons + power, **no touch, no front light** | $25 Assembly Kit (self-assembled, open frame); $29.90 Complete Kit (factory-assembled, 3D-printed PLA case, 120×68×6.3 mm, 43 g). Complete Kit out of stock as of 2026-10-18 | Effectively the replacement for the EOL M5PaperS3, minus touch. Open hardware: schematics, pin map, enclosure files, ESP-IDF factory firmware source. Same panel as LilyGO T5. Best dev board for the 16-gray path; not shippable to readers as is. |
| **Custom ODM build** | ESP32-S3 module + ED043WC3 4.3" panel + touch overlay + battery + case | Panel $15–19 retail, ~$30 at 10 pcs (PVI distributor); whole unit plausibly $35–50 at 1,000 pcs + tooling NRE | ESP32S.com (Shenzhen) advertises design-to-manufacture for ESP32 products. Months of lead time; cheapest per unit; fully ours. |

M5Stack M5PaperS3 (4.7", ESP32-S3, touch, SD) is **end of life**; successor
M5Paper Color is a 4" colour panel, out of stock. M5Stack's current
e-paper boards are PaperMono (3.97", touch + front light) and PaperDIY (4.7",
no touch or light); both are in the table above.

### PaperMono: fit for Midād (2026-10-24)

- **Rendering:** a drop-in for our current target. 480×800 is the size
  `LayoutConfig` and the simulator already use, and 4 gray levels is what the
  X4 tone path (`to_planes`, `ToneBands`) already produces. The SSD1677 is one
  of the three X4 controllers (see `eink-antialiasing.md`), so the gray-plane
  write sequence should carry over closely.
- **Reader hardware:** touch, front light, 1150 mAh battery and a finished
  case, which the PaperDIY lacks. Brightness control and colour temperature
  are not documented.
- **Openness:** schematics, ESP-IDF factory firmware (M5PaperMono-UserDemo),
  Arduino/UiFlow2 support; no lock-in like Xteink reseller units.
- **Caveats:** supply is in limited batches, and M5Stack is a dev-board maker.
  Ask before assuming branded bulk orders are possible.
- **Use:** the best test device we can buy today (better than a used Kobo:
  same SoC, panel size and resolution as the X4). It is also a credible
  fallback product if Xteink white-label terms fall through.

### PaperDIY: fit for Midād (2026-10-24)

- **Rendering:** better than the X4 on paper. 16 gray levels against the X4's
  4 tones, and ~234 ppi against 219. `quran-core` already supports this:
  `LayoutConfig` takes any width/height and `output::to_gray` handles 16
  levels. Portrait 540×960 (ratio 0.56) is close to 480×800 (0.60), so a
  Mushaf page fits with slightly taller lines.
- **Display driver:** the panel is driven over an 8-bit parallel bus straight
  from the ESP32-S3 (EPD_DB0–7, CKV/SPV/XLE/XSTL in the pin map), as with the
  LilyGO T5. That is a different driver from the X4's, so it needs its own
  `x4_hal`-style shim (M5GFX or epdiy). The HAL C API in REQUIREMENTS 6.7
  already allows `gray_levels() == 16`.
- **Gaps for readers:** no front light (no reading in the dark), no touch (two
  buttons can turn pages, but menus and surah/juz jumps get clumsy), 140 mAh
  battery (small; peak draw 161 mA during refresh), PLA hobby case.
- **Use:** buy one as the second ESP32 target and the 16-gray test bed instead
  of the LilyGO T5: it is cheaper and comes with a battery and case. Its open
  schematics are also a starting point for the custom ODM build, which could
  then use the 4.7" ED047TC1 instead of the 4.3" ED043WC3.

## Track 2 — Android e-readers (needs an Android frontend, no hardware work)

| Supplier | Hardware | Price / MOQ |
|---|---|---|
| Shenzhen JingWah | 6" 300 ppi, RK3566, Android 11, custom logo | $120–180, MOQ 1 |
| Shenzhen Vitek | 6", old RK2818, customization available | $45–48, MOQ 500 |
| Shenzhen Diyin | 6" ODM reader | $44, MOQ 1,000 |
| Shenzhen Panbom | 6" OEM reader | ~$50, MOQ 3,000 |

`quran-core` would run via the Android NDK. Best-looking Mushaf (grayscale,
300 ppi) at the highest unit cost.

## Track 3 — cheap RTOS readers (not usable)

Shenzhen Skyworld 6" RTOS reader ($32–57, MOQ 1, OEM/ODM) and similar
listings run closed firmware with no SDK. They can carry a logo but cannot
run our app.

## Other platforms (not for bulk branding)

- **Kobo**: Linux/ARM, homebrew-friendly, one frontend covers all models
  (framebuffer `/dev/fb0` + mxcfb refresh ioctl + evdev). Good real-e-ink
  test platform; not white-label.
- **Kindle**: same shape as Kobo but requires a jailbreak; not a product path.

## Recommendation

1. Email Xteink (business@xteink.com) for white-label terms — zero engineering.
2. In parallel order one **M5Stack PaperMono Lite** ($55) as the first real
   device: same resolution, tone count and controller family as the X4, with
   touch and front light. Ask M5Stack about volume and custom branding.
3. Optional: one PaperDIY ($25) to prove the firmware handles a second panel
   (4.7", 16 gray, parallel bus).
4. If volume justifies it, do the custom ED043WC3 build for margin.

## Sources

- Alibaba ODM e-ink readers: https://www.alibaba.com/countrysearch/CN/odm-e--ink-ebook-reader.html
- Alibaba e-ink reader factories: https://www.alibaba.com/countrysearch/CN/e-ink-reader.html
- Xteink contact: https://www.xteink.com/pages/contact-us
- Xteink X4 Pro: https://www.xteink.com/products/xteink-x4-pro-pocket-ereader
- Xteink X4 Classic: https://www.xteink.com/products/xteink-x4-classic-pocket-ereader
- CNX Software on the X4 Pro: https://www.cnx-software.com/2026/07/23/99-xteink-x4-pro-4-3-inch-touchscreen-ereader-to-support-crosspoint-reader-open-source-firmware/
- Baidu Wiki on Xteink: https://baike.baidu.com/en/item/Xteink%20X4/3695504
- Hackaday on ESP32 e-ink devices: https://hackaday.com/2026/08/27/eeink-provides-eink-esp32-powered-text-adventures/
- LilyGO T5 on Alibaba: https://www.alibaba.com/product-detail/LILYGO-TTGO-T5-4-7-Inch-1600717745311.html
- LilyGO T5 store: https://lilygo.cc/products/t5-4-7-inch-e-paper-v2-3
- CNX Software on PaperMono: https://www.cnx-software.com/2026/08/21/m5stack-paper-mono-an-esp32-s3-e-paper-development-board-with-3-97-inch-touchscreen-lora-and-nfc/
- LinuxGizmos on PaperMono: https://linuxgizmos.com/esp32-s3-handhelds-with-3-97-inch-e-paper-and-optional-lora-nfc/
- M5Stack PaperMono launch post: https://shop.m5stack.com/blogs/news/m5stack-launches-papermono-a-compact-e-ink-development-terminal-for-connected-projects
- M5Stack PaperDIY Complete Kit: https://shop.m5stack.com/products/paperdiy-complete-kit-esp32-s3
- PaperDIY docs (specs, pin map): https://docs.m5stack.com/en/core/PaperDIY_Complete_Kit
- PaperDIY launch coverage: https://linuxgizmos.com/m5stack-paperdiy-assembly-kit-opens-up-4-7-inch-e-paper-development/
- M5PaperS3 (EOL): https://shop.m5stack.com/products/m5papers3-esp32s3-development-kit
- ED043WC3 panel on AliExpress: https://www.aliexpress.us/item/3256808142502756.html
- ED043WC3 PVI distributor: https://www.einklcd.com/sale-11715178-pvi-epd-4-3-inch-e-reader-display-panel-ed043wc3-for-e-book-reader-mobile-phone.html
- ESP32S.com ODM: https://esp32s.com/blog/odm-vs-oem-vs-licensing-choosing-the-right-path-for-your-esp32-based-product-with-esp32s-com/
- Vitek 6" reader: https://vitekfactory.en.made-in-china.com/product/exFULwzlAdhT/China-6-Inch-Portable-E-Reader-Whitepaper-Oed-E-Ink-Reader-Tablet-E-Book.html
- Panbom on Global Sources: https://www.globalsources.com/product/e-book-reader_1172700378f.htm
