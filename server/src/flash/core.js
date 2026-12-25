// Pure helpers of the web installer, ported from deploy/x4/flash.py so the
// page makes the same decisions: which slot holds stock, what the boot
// selector should say, which model a build is for. No DOM, no device: the
// server's tests run this file under Node (server/tests/flash_core.mjs).

export const FLASH_SIZE = 16 * 1024 * 1024;
export const OTADATA_OFF = 0xe000;
export const OTADATA_LEN = 0x2000;
// App slots of the stock ESP32-S3 partition table: (offset, size).
export const SLOTS = [
  [0x10000, 0x7e0000],
  [0x7f0000, 0x7e0000],
];
const ESP_OTA_IMG_VALID = 2;
const ESP_OTA_IMG_INVALID = 3;
const ESP_OTA_IMG_ABORTED = 4;
// The USB product name each build carries (firmware/platformio.ini).
export const MODEL_TAGS = { x4pro: "Rahl_X4_Pro", x4c: "Rahl_X4_Classic", picco: "Rahl_Picco" };
export const MODEL_NAMES = { x4pro: "X4 Pro", x4c: "X4 Classic", picco: "BOOX Picco" };

export const TABLE_OFF = 0x8000;
export const TABLE_LEN = 0xc00;

/**
 * What the installer needs to know about a device; each page names its own
 * in <body data-device>. `selector`: the stock firmware stays in the other
 * slot and otadata picks one. The Picco has a single slot (as in
 * deploy/picco/flash.py): Raḥl replaces what is there, nothing else is written.
 */
export const DEVICES = {
  x4: { id: "x4", name: "X4", long: "Xteink X4 Pro or X4 Classic", slots: SLOTS, selector: true, models: ["x4pro", "x4c"] },
  picco: { id: "picco", name: "Picco", long: "BOOX Picco", slots: [[0xe0000, 0xe70000]], selector: false, models: ["picco"],
    // The vendor's whole table (type, subtype, offset, size), as in flash.py.
    table: [
      [1, 0x02, 0x9000, 0xc000], [1, 0x00, 0x15000, 0x2000], [0, 0x00, 0x20000, 0xc0000],
      [0, 0x10, 0xe0000, 0xe70000], [1, 0x82, 0xf50000, 0x80000], [1, 0x03, 0xfd0000, 0x10000],
    ] },
};

/** The entries of a binary partition table: [[type, subtype, offset, size]]. */
export function partitions(raw) {
  const dv = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
  const out = [];
  for (let i = 0; i + 32 <= raw.length && dv.getUint16(i, true) === 0x50aa; i += 32) {
    out.push([raw[i + 2], raw[i + 3], dv.getUint32(i + 4, true), dv.getUint32(i + 8, true)]);
  }
  return out;
}

/**
 * The device ("x4", "picco") a partition table belongs to, or null. The
 * Picco's must be the vendor's in every entry; the X4 goes by its app slots.
 */
export function deviceOfTable(raw) {
  const parts = partitions(raw);
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  if (same(parts, DEVICES.picco.table)) return "picco";
  const ota = parts.filter(([type, sub]) => type === 0 && sub >= 0x10 && sub < 0x20);
  return same(ota, SLOTS.map(([off, size], i) => [0, 0x10 + i, off, size])) ? "x4" : null;
}

const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

/** zlib.crc32(bytes, init), as flash.py computes the otadata entry CRC. */
export function crc32(bytes, init = 0) {
  let c = (init ^ 0xffffffff) >>> 0;
  for (const b of bytes) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function u32le(n) {
  const b = new Uint8Array(4);
  new DataView(b.buffer).setUint32(0, n >>> 0, true);
  return b;
}

/**
 * An otadata partition image whose single valid entry boots `slot`: seq u32,
 * 20 label bytes (0xFF), state u32, crc u32 = crc32(seq, 0xFFFFFFFF). The
 * bootloader boots slot (seq - 1) % 2 of the highest valid seq; the second
 * sector stays erased, as stock has it.
 */
export function otadataImage(slot) {
  const img = new Uint8Array(OTADATA_LEN).fill(0xff);
  const dv = new DataView(img.buffer);
  const seq = 1 + slot;
  dv.setUint32(0, seq, true);
  dv.setUint32(24, ESP_OTA_IMG_VALID, true);
  dv.setUint32(28, crc32(u32le(seq), 0xffffffff), true);
  return img;
}

/** Which app slot a dump's otadata boots, or null when no entry is valid. */
export function activeSlot(data) {
  const dv = new DataView(data.buffer, data.byteOffset, data.byteLength);
  let best = null;
  for (const off of [OTADATA_OFF, OTADATA_OFF + 0x1000]) {
    const seq = dv.getUint32(off, true);
    const state = dv.getUint32(off + 24, true);
    const crc = dv.getUint32(off + 28, true);
    if (seq === 0xffffffff || crc !== crc32(u32le(seq), 0xffffffff)) continue;
    if (state === ESP_OTA_IMG_INVALID || state === ESP_OTA_IMG_ABORTED) continue;
    if (best === null || seq > best) best = seq;
  }
  return best === null ? null : (best - 1) % 2;
}

const latin1 = new TextDecoder("latin1");

/**
 * What a slot of a dump holds: 'empty', 'stock', 'rahl' or 'unknown'
 * (Picco: 'empty', 'rahl' or 'other'). By contents, never by the boot
 * selector: a dump taken after an install has the selector on Raḥl's slot.
 */
export function slotKind(data, slot, device = DEVICES.x4) {
  const [off, len] = device.slots[slot];
  if (data[off] === 0xff) return "empty";
  const s = latin1.decode(data.subarray(off, off + len));
  if (!device.selector) return s.includes(MODEL_TAGS.picco) ? "rahl" : "other";
  if (s.includes("Rahl_X4") || s.includes("Midad_X4")) return "rahl";
  if (s.includes("ESP32S3_X4") || s.toLowerCase().includes("xteink")) return "stock";
  return "unknown";
}

export function slotKinds(data, device = DEVICES.x4) {
  return device.slots.map((_, i) => slotKind(data, i, device));
}

/**
 * Why an ESP32 app image is incomplete or damaged, or null: its segments,
 * its checksum and, when it carries one, its SHA-256. As in flash.py.
 */
export async function imageError(data) {
  if (data.length < 24 || data[0] !== 0xe9) return "empty";
  const dv = new DataView(data.buffer, data.byteOffset, data.byteLength);
  let pos = 24, check = 0xef;
  for (let n = 0; n < data[1]; n++) {
    if (pos + 8 > data.length) return "cut short";
    const end = pos + 8 + dv.getUint32(pos + 4, true);
    if (end > data.length) return "cut short";
    for (pos += 8; pos < end; pos++) check ^= data[pos];
  }
  const end = pos + 16 - (pos % 16);  // the checksum is the last byte of its 16
  if (end > data.length) return "cut short";
  if (data[end - 1] !== check) return "damaged (checksum)";
  if (data[23] === 1) {
    const want = new Uint8Array(await crypto.subtle.digest("SHA-256", data.slice(0, end)));
    if (end + 32 > data.length || want.some((v, i) => v !== data[end + i])) return "damaged (SHA-256)";
  }
  return null;
}

/** The model a build of Raḥl in `data` was made for, or null (none, or both). */
export function modelOf(data) {
  const s = latin1.decode(data);
  const found = Object.entries(MODEL_TAGS).filter(([, tag]) => s.includes(tag));
  return found.length === 1 ? found[0][0] : null;
}

/**
 * Where to install: the slot stock does not occupy, or the Picco's only
 * one. Throws with a message for the user when the dump doesn't allow a
 * safe choice.
 */
export function installPlan(backup, fwSize, device = DEVICES.x4) {
  const kinds = slotKinds(backup, device);
  if (!device.selector) {
    if (deviceOfTable(backup.subarray(TABLE_OFF, TABLE_OFF + TABLE_LEN)) !== device.id) {
      throw new Error(`The backup is not from a ${device.long}. Nothing was written.`);
    }
    if (fwSize > device.slots[0][1]) throw new Error("The firmware is larger than the app slot.");
    return { slot: 0, stock: null, kinds, replaces: kinds[0] === "rahl" };
  }
  const stock = kinds.flatMap((k, i) => (k === "stock" ? [i] : []));
  if (stock.length !== 1) {
    throw new Error(
      `Can't tell which slot holds the stock firmware (app0: ${kinds[0]}, app1: ${kinds[1]}). ` +
        "Nothing was written. Use a backup taken before any install."
    );
  }
  const slot = 1 - stock[0];
  if (kinds[slot] === "unknown") {
    throw new Error(`Slot app${slot} holds an image that is neither stock nor Raḥl. Nothing was written.`);
  }
  if (fwSize > SLOTS[slot][1]) throw new Error(`The firmware is larger than slot app${slot}.`);
  return { slot, stock: stock[0], kinds, replaces: kinds[slot] === "rahl" };
}

/** `key=value` lines of a manifest (the `rahl-ota 1` header is checked). */
export function parseManifest(text) {
  const lines = text.split("\n");
  if (lines[0] !== "rahl-ota 1") throw new Error("not a Raḥl manifest");
  const m = {};
  for (const line of lines.slice(1)) {
    const i = line.indexOf("=");
    if (i > 0) m[line.slice(0, i)] = line.slice(i + 1);
  }
  for (const k of ["build", "version", "file", "size", "sha256"]) {
    if (!m[k]) throw new Error(`manifest has no ${k}`);
  }
  if (!/^[0-9]+$/.test(m.build) || !/^[0-9]+$/.test(m.size) || !/^[0-9a-f]{64}$/.test(m.sha256)) {
    throw new Error("manifest fields are malformed");
  }
  if (!/^[A-Za-z0-9._-]{1,64}$/.test(m.file) || m.file.startsWith(".")) throw new Error("bad file name");
  m.build = Number(m.build);
  m.size = Number(m.size);
  return m;
}

/** The MAC a backup's file name records (rahl-backup-<12 hex>-…), as aa:bb:…, or null. */
export function macFromName(name) {
  const m = /(?:^|[^0-9a-f])([0-9a-f]{12})(?:[^0-9a-f]|$)/i.exec(name);
  return m ? m[1].toLowerCase().match(/../g).join(":") : null;
}

/** A zip entry name safe to write under the card root: quran/…, no dot-dot. */
export function safePackPath(name) {
  if (name.endsWith("/")) return null;
  const parts = name.split("/");
  if (parts[0] !== "quran" || parts.length < 2) return null;
  if (parts.some((p) => p === "" || p === "." || p === ".." || p.includes("\\"))) return null;
  return parts;
}

/**
 * Copies pack entries ({parts, data}) under `root` (a directory handle: the
 * card), skipping files whose bytes are already there, then removes what
 * quran/ holds beyond them (an older pack's files, macOS ._ files), as
 * make_sd.py does. Nothing outside quran/ is touched.
 */
export async function writePack(root, entries, onProgress = () => {}) {
  const total = entries.reduce((n, e) => n + e.data.length, 0);
  let doneBytes = 0, written = 0, same = 0, removed = 0;
  const dirs = new Map();
  async function dirOf(parts) {
    let path = "", dir = root;
    for (const p of parts) {
      path += "/" + p;
      if (!dirs.has(path)) dirs.set(path, await dir.getDirectoryHandle(p, { create: true }));
      dir = dirs.get(path);
    }
    return dir;
  }
  for (const e of entries) {
    const dir = await dirOf(e.parts.slice(0, -1));
    const name = e.parts[e.parts.length - 1];
    let unchanged = false;
    try {
      const f = await (await dir.getFileHandle(name)).getFile();
      if (f.size === e.data.length) unchanged = sameBytes(new Uint8Array(await f.arrayBuffer()), e.data);
    } catch {
      // not there yet
    }
    if (unchanged) {
      same++;
    } else {
      const w = await (await dir.getFileHandle(name, { create: true })).createWritable();
      await w.write(e.data);
      await w.close();
      written++;
    }
    doneBytes += e.data.length;
    onProgress(doneBytes, total, written, same);
  }
  const keep = new Set(entries.map((e) => e.parts.join("/")));
  const keepDirs = new Set(entries.flatMap((e) => e.parts.slice(0, -1).map((_, i) => e.parts.slice(0, i + 1).join("/"))));
  async function prune(dir, path) {
    const names = [];
    for await (const [name, h] of dir.entries()) names.push([name, h]);
    for (const [name, h] of names) {
      const p = path + "/" + name;
      if (h.kind === "directory" && keepDirs.has(p)) {
        await prune(h, p);
      } else if (h.kind === "directory" || !keep.has(p)) {
        await dir.removeEntry(name, { recursive: true });
        removed++;
      }
    }
  }
  await prune(await root.getDirectoryHandle("quran"), "quran");
  return { written, same, removed };
}

function sameBytes(a, b) {
  if (a.length !== b.length) return false;
  // Compare 32 bits at a time where the buffers allow it.
  const n = a.byteOffset % 4 === 0 && b.byteOffset % 4 === 0 ? a.length >> 2 : 0;
  const a32 = new Uint32Array(a.buffer, a.byteOffset, n), b32 = new Uint32Array(b.buffer, b.byteOffset, n);
  for (let i = 0; i < n; i++) if (a32[i] !== b32[i]) return false;
  for (let i = n * 4; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}
