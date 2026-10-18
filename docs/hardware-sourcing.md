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
| **Custom ODM build** | ESP32-S3 module + ED043WC3 4.3" panel + touch overlay + battery + case | Panel $15–19 retail, ~$30 at 10 pcs (PVI distributor); whole unit plausibly $35–50 at 1,000 pcs + tooling NRE | ESP32S.com (Shenzhen) advertises design-to-manufacture for ESP32 products. Months of lead time; cheapest per unit; fully ours. |

M5Stack M5PaperS3 (4.7", ESP32-S3, touch, SD) is **end of life**; successor
M5Paper Color is a 4" colour panel, out of stock.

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
2. In parallel order one LilyGO T5 S3 as a second ESP32 target to prove the
   firmware is not tied to one vendor.
3. If volume justifies it, do the custom ED043WC3 build for margin.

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
- M5PaperS3 (EOL): https://shop.m5stack.com/products/m5papers3-esp32s3-development-kit
- ED043WC3 panel on AliExpress: https://www.aliexpress.us/item/3256808142502756.html
- ED043WC3 PVI distributor: https://www.einklcd.com/sale-11715178-pvi-epd-4-3-inch-e-reader-display-panel-ed043wc3-for-e-book-reader-mobile-phone.html
- ESP32S.com ODM: https://esp32s.com/blog/odm-vs-oem-vs-licensing-choosing-the-right-path-for-your-esp32-based-product-with-esp32s-com/
- Vitek 6" reader: https://vitekfactory.en.made-in-china.com/product/exFULwzlAdhT/China-6-Inch-Portable-E-Reader-Whitepaper-Oed-E-Ink-Reader-Tablet-E-Book.html
- Panbom on Global Sources: https://www.globalsources.com/product/e-book-reader_1172700378f.htm
