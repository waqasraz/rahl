// The web installer's decisions (src/flash/core.js), checked under Node:
//   node --test server/tests/flash_core.mjs
// Expected otadata bytes are deploy/x4/flash.py's otadata_image output.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  FLASH_SIZE, OTADATA_OFF, SLOTS, otadataImage, activeSlot, slotKinds, modelOf, installPlan,
  parseManifest, macFromName, safePackPath,
  DEVICES, TABLE_OFF, deviceOfTable, imageError,
} from "../src/flash/core.js";

const hex = (b) => Buffer.from(b).toString("hex");
const ascii = (s) => new TextEncoder().encode(s);

function dump(app0, app1, selector = 0) {
  const d = new Uint8Array(FLASH_SIZE).fill(0xff);
  d[0] = 0xe9;
  d.set(otadataImage(selector), OTADATA_OFF);
  for (const [slot, kind] of [[0, app0], [1, app1]]) {
    const [off] = SLOTS[slot];
    if (kind === "empty") continue;
    d[off] = 0xe9;
    const tag = { stock: "ESP32S3_X4 board", pro: "Rahl_X4_Pro", classic: "Rahl_X4_Classic", other: "hello" }[kind];
    d.set(ascii(tag), off + 4096);
  }
  return d;
}

test("otadata matches flash.py byte for byte", () => {
  assert.equal(hex(otadataImage(0).slice(0, 32)), "01000000" + "ff".repeat(20) + "02000000" + "9a984347");
  assert.equal(hex(otadataImage(1).slice(0, 32)), "02000000" + "ff".repeat(20) + "02000000" + "7437f655");
  assert.ok(otadataImage(1).slice(32).every((b) => b === 0xff));
});

test("the boot selector is read back", () => {
  assert.equal(activeSlot(dump("stock", "empty", 0)), 0);
  assert.equal(activeSlot(dump("stock", "pro", 1)), 1);
  const blank = new Uint8Array(FLASH_SIZE).fill(0xff);
  assert.equal(activeSlot(blank), null);
});

test("slots are told apart by their contents", () => {
  assert.deepEqual(slotKinds(dump("stock", "empty")), ["stock", "empty"]);
  assert.deepEqual(slotKinds(dump("pro", "stock", 0)), ["rahl", "stock"]);
  assert.deepEqual(slotKinds(dump("stock", "other")), ["stock", "unknown"]);
  assert.equal(modelOf(dump("stock", "classic")), "x4c");
  assert.equal(modelOf(dump("stock", "empty")), null);
});

test("install goes into the slot stock does not occupy", () => {
  assert.deepEqual(installPlan(dump("stock", "empty"), 2e6), { slot: 1, stock: 0, kinds: ["stock", "empty"], replaces: false });
  assert.equal(installPlan(dump("pro", "stock", 0), 2e6).slot, 0);
  assert.equal(installPlan(dump("stock", "pro", 1), 2e6).replaces, true);
  assert.throws(() => installPlan(dump("stock", "stock"), 2e6), /stock firmware/);
  assert.throws(() => installPlan(dump("pro", "pro"), 2e6), /stock firmware/);
  assert.throws(() => installPlan(dump("stock", "other"), 2e6), /neither stock nor/);
  assert.throws(() => installPlan(dump("stock", "empty"), 9e6), /larger/);
});

test("manifests are parsed strictly", () => {
  const sha = "a".repeat(64);
  const m = parseManifest(`rahl-ota 1\ndevice=x4pro\nbuild=168\nversion=0.2.168\nfile=firmware.bin\nsize=2049824\nsha256=${sha}\nsig=00\n`);
  assert.equal(m.build, 168);
  assert.equal(m.size, 2049824);
  assert.throws(() => parseManifest("midad-ota 1\n"), /not a/);
  assert.throws(() => parseManifest(`rahl-ota 1\nbuild=1\nversion=v\nfile=../x\nsize=1\nsha256=${sha}\n`), /bad file/);
});

test("backup names and pack paths", () => {
  assert.equal(macFromName("rahl-backup-cc68c7b382c4-20261120-101010.bin"), "cc:68:c7:b3:82:c4");
  assert.equal(macFromName("flash-20261029-100227.bin"), null);
  assert.deepEqual(safePackPath("quran/fonts/a.ttf"), ["quran", "fonts", "a.ttf"]);
  for (const bad of ["quran/", "rahl/rahl.cfg", "quran/../x", "quran//a", "/quran/a", "quran\\a"]) {
    assert.equal(safePackPath(bad), null, bad);
  }
});

// (type, subtype, offset, size, name) rows as a binary partition table.
function table(rows) {
  const raw = new Uint8Array(0xc00).fill(0xff);
  const dv = new DataView(raw.buffer);
  rows.forEach(([type, sub, off, size, name], i) => {
    const o = i * 32;
    raw.fill(0, o, o + 32);
    dv.setUint16(o, 0x50aa, true);
    raw[o + 2] = type;
    raw[o + 3] = sub;
    dv.setUint32(o + 4, off, true);
    dv.setUint32(o + 8, size, true);
    raw.set(ascii(name), o + 12);
  });
  return raw;
}
const PICCO_TABLE = table([
  [1, 2, 0x9000, 0xc000, "nvs"], [1, 0, 0x15000, 0x2000, "otadata"], [0, 0, 0x20000, 0xc0000, "safeboot"],
  [0, 0x10, 0xe0000, 0xe70000, "app"], [1, 0x82, 0xf50000, 0x80000, "spiffs"],
  [1, 3, 0xfd0000, 0x10000, "coredump"],
]);
const X4_TABLE = table([
  [1, 2, 0x9000, 0x5000, "nvs"], [1, 0, 0xe000, 0x2000, "otadata"],
  [0, 0x10, 0x10000, 0x7e0000, "app0"], [0, 0x11, 0x7f0000, 0x7e0000, "app1"],
]);

function piccoDump(tag, tbl = PICCO_TABLE) {
  const d = new Uint8Array(FLASH_SIZE).fill(0xff);
  d[0] = 0xe9;
  d.set(tbl, TABLE_OFF);
  d[0xe0000] = 0xe9;
  d.set(ascii(tag), 0xe0000 + 4096);
  return d;
}

test("the partition table tells the readers apart", () => {
  assert.equal(deviceOfTable(PICCO_TABLE), "picco");
  assert.equal(deviceOfTable(X4_TABLE), "x4");
  assert.equal(deviceOfTable(new Uint8Array(0xc00).fill(0xff)), null);
  // Any entry moved or resized (here safeboot, into the app slot): refused.
  const grown = PICCO_TABLE.slice();
  new DataView(grown.buffer).setUint32(2 * 32 + 8, 0xd0000, true);
  assert.equal(deviceOfTable(grown), null);
  assert.equal(deviceOfTable(table([[0, 0x10, 0xe0000, 0xe70000, "app"]])), null);
});

test("the Picco's one slot is replaced, only on a Picco", () => {
  const P = DEVICES.picco;
  assert.deepEqual(installPlan(piccoDump("BOOX"), 2e6, P), { slot: 0, stock: null, kinds: ["other"], replaces: false });
  assert.equal(installPlan(piccoDump("Rahl_Picco"), 2e6, P).replaces, true);
  assert.equal(modelOf(piccoDump("Rahl_Picco")), "picco");
  assert.throws(() => installPlan(piccoDump("BOOX", X4_TABLE), 2e6, P), /not from a BOOX Picco/);
  assert.throws(() => installPlan(piccoDump("BOOX"), 0xe70001, P), /larger/);
});

test("imageError: a whole app passes; empty, cut or changed ones do not", async () => {
  const body = new Uint8Array(100).map((_, i) => i * 7);
  const img = new Uint8Array(144 + 32);  // 24 + 8 + 100, checksum at 143, SHA-256
  img.set([0xe9, 1]);
  img[23] = 1;
  img[28] = body.length;
  img.set(body, 32);
  img[143] = body.reduce((x, b) => x ^ b, 0xef);
  img.set(new Uint8Array(await crypto.subtle.digest("SHA-256", img.slice(0, 144))), 144);
  assert.equal(await imageError(img), null);
  const slot = new Uint8Array(4096).fill(0xff);
  assert.equal(await imageError(slot), "empty");
  slot.set(img);
  assert.equal(await imageError(slot), null);
  assert.equal(await imageError(img.slice(0, 90)), "cut short");
  assert.match(await imageError(img.slice(0, 150)), /SHA-256/);
  const flipped = img.slice();
  flipped[60] ^= 1;
  assert.match(await imageError(flipped), /checksum/);
});
