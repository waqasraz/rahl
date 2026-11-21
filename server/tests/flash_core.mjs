// The web installer's decisions (src/flash/core.js), checked under Node:
//   node --test server/tests/flash_core.mjs
// Expected otadata bytes are deploy/x4/flash.py's otadata_image output.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  FLASH_SIZE, OTADATA_OFF, SLOTS, otadataImage, activeSlot, slotKinds, modelOf, installPlan,
  parseManifest, macFromName, safePackPath,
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
