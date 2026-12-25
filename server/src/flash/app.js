// The web installer: Web Serial (esptool-js) for the reader's flash, the
// File System Access API for its card. Two pages share it, /flash (Xteink X4)
// and /flash/picco (BOOX Picco); <body data-device> says which. Same rules as
// deploy/x4/flash.py and deploy/picco/flash.py: a full backup before the
// first write, on the X4 only into the slot stock does not occupy, on the
// Picco only into its one app slot, the bootloader and partition table never
// written.
import { ESPLoader, Transport } from "/flash/esptool.js";
import {
  FLASH_SIZE, OTADATA_OFF, OTADATA_LEN, TABLE_OFF, TABLE_LEN, DEVICES, MODEL_NAMES,
  deviceOfTable, otadataImage, slotKinds, modelOf, imageError, installPlan, parseManifest, macFromName, safePackPath,
  writePack,
} from "/flash/core.js";

const SparkMD5 = window.SparkMD5;
const fflate = window.fflate;
const ESPRESSIF_VID = 0x303a;
const BAUD = 921600;
// esptool-js's readFlash re-copies its buffer on every packet: small reads.
const READ_CHUNK = 256 * 1024;
const CHANNEL = "stable";

const D = DEVICES[document.body.dataset.device];
const $ = (id) => document.getElementById(id);
/** The chosen build: the radio button, or the page's only model. */
const chosenModel = () =>
  D.models.length === 1 ? D.models[0] : document.querySelector('input[name="model"]:checked')?.value;
const S = { port: null, transport: null, loader: null, mac: null, locked: [], backup: null, busy: false, manifests: {} };

// ---- small UI helpers ----

const logEl = $("log");
function log(line) {
  logEl.textContent += line + "\n";
  logEl.scrollTop = logEl.scrollHeight;
}
const terminal = {
  clean() {},
  writeLine(d) { log(d); },
  write(d) { logEl.textContent += d; },
};

function status(id, text, kind = "") {
  note(id, text, kind);
  if (text) log(`[${id.replace("-status", "")}] ${text}`);
}

/** A status line that changes often (progress): shown, not logged. */
function note(id, text, kind = "") {
  const el = $(id);
  el.setAttribute("role", kind === "err" ? "alert" : "status");
  el.textContent = text;
  el.className = "status" + (kind ? " " + kind : "");
}

function progress(id, frac) {
  const el = $(id);
  if (frac === null) { el.hidden = true; return; }
  el.hidden = false;
  el.firstElementChild.style.width = Math.max(0, Math.min(1, frac)) * 100 + "%";
}

const mb = (n) => (n / 1048576).toFixed(n < 10485760 ? 1 : 0) + " MB";
const hex = (buf) => [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");
async function sha256(bytes) { return hex(await crypto.subtle.digest("SHA-256", bytes)); }
const stamp = (d = new Date()) => d.toISOString().slice(0, 19).replace(/[-:]/g, "").replace("T", "-");

function done(stepId, yes = true) { $(stepId).classList.toggle("done", yes); }

/**
 * Tells the server a step finished or failed, for the counts on its status
 * page. Sends the step, the model or pack, its build and the error shown;
 * never the reader's MAC address or anything from its flash or card.
 */
function report(step, ok, extra = {}) {
  const body = { step, ok, ...extra };
  if (body.error) {
    body.error = body.error
      .replace(/\b[0-9a-f]{2}([:-])(?:[0-9a-f]{2}\1){4}[0-9a-f]{2}\b/gi, "<mac>")
      .replace(/\b[0-9a-f]{12}\b/gi, "<mac>");
  }
  fetch("/v1/installer", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
    keepalive: true,
  }).catch(() => {});
}

/**
 * Runs one operation at a time; errors land in the step's status line and,
 * when `step` is given, are reported (except the user cancelling a picker).
 */
async function run(statusId, fn, step) {
  if (S.busy) return;
  S.busy = true;
  refresh();
  try {
    await fn();
  } catch (e) {
    console.error(e);
    status(statusId, explain(e), "err");
    const cancelled = e && (e.name === "NotFoundError" || e.name === "AbortError");
    if (step && !cancelled) report(step, false, { error: explain(e) });
  } finally {
    S.busy = false;
    refresh();
  }
}

const RECONNECT = D.id === "picco"
  ? "Unplug the Picco and switch it off, hold Power and Up while plugging it back in (about ten seconds), and connect again."
  : "Unplug and replug the X4 (press its power key so it's awake), eject the card if it's mounted, and connect again.";

function explain(e) {
  const msg = (e && e.message) || String(e);
  if (/No port selected|NotFoundError/i.test(msg)) return "No device chosen.";
  if (/Failed to open|NetworkError|device has been lost|disconnected|Failed to execute 'open'/i.test(msg)) {
    return msg + ". " + RECONNECT;
  }
  if (/Timeout|timed out|Failed to connect/i.test(msg)) {
    return msg + ". " + RECONNECT;
  }
  return msg;
}

function refresh() {
  const connected = !!S.loader;
  const ok = connected && S.locked.length === 0;
  const free = !S.busy;
  const agreed = $("agree").checked;
  $("connect").disabled = !free || connected || !navigator.serial || !agreed;
  $("connect").hidden = connected;
  $("disconnect").hidden = !connected;
  $("disconnect").disabled = !free;
  $("backup").disabled = !(free && ok);
  $("backup-file").disabled = !(free && ok);
  $("backup-file-label").classList.toggle("disabled", !(free && ok));
  $("backup-save").hidden = !S.backup;
  $("backup-save").disabled = !free;
  if ($("model")) $("model").disabled = !(free && ok && S.backup);
  const m = S.manifests[chosenModel()];
  $("install").disabled = !(free && ok && S.backup && m);
  $("install").textContent = m ? `Install Raḥl ${m.version}` : "Install";
  $("restore").disabled = !(free && ok);
  $("card").disabled = !free || !window.showDirectoryPicker || !agreed;
}

// ---- backups kept in this browser (IndexedDB), as flash.py keeps out/x4/ ----

function db() {
  return new Promise((resolve, reject) => {
    const r = indexedDB.open("rahl-installer", 1);
    r.onupgradeneeded = () => {
      const store = r.result.createObjectStore("backups", { keyPath: "id", autoIncrement: true });
      store.createIndex("mac", "mac");
    };
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error);
  });
}

async function storeBackup(rec) {
  try {
    const d = await db();
    await new Promise((resolve, reject) => {
      const tx = d.transaction("backups", "readwrite");
      tx.objectStore("backups").add({ ...rec, data: new Blob([rec.data]) });
      tx.oncomplete = resolve;
      tx.onerror = () => reject(tx.error);
    });
    return true;
  } catch (e) {
    log("could not keep the backup in this browser: " + e);
    return false;
  }
}

/** Intact backups of this unit, newest first (size and SHA-256 re-checked). */
async function storedBackups(mac) {
  let recs = [];
  try {
    const d = await db();
    recs = await new Promise((resolve, reject) => {
      const r = d.transaction("backups").objectStore("backups").index("mac").getAll(mac);
      r.onsuccess = () => resolve(r.result);
      r.onerror = () => reject(r.error);
    });
  } catch (e) {
    log("browser storage unavailable: " + e);
    return [];
  }
  const out = [];
  for (const rec of recs.sort((a, b) => (a.taken < b.taken ? 1 : -1))) {
    const data = new Uint8Array(await rec.data.arrayBuffer());
    if (data.length !== FLASH_SIZE || (await sha256(data)) !== rec.sha256) {
      log(`stored backup from ${rec.taken} no longer matches its hash; ignored`);
      continue;
    }
    out.push({ ...rec, data });
  }
  return out;
}

function describeBackup(b) {
  const slots = D.selector ? `: app0 ${b.slots[0]}, app1 ${b.slots[1]}` : "";
  return `${b.source} from ${new Date(b.taken).toLocaleString()}${slots}` +
    (b.pristine ? " (taken before Raḥl)" : "");
}

function saveFile(bytes, name) {
  const url = URL.createObjectURL(new Blob([bytes], { type: "application/octet-stream" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

function backupName(b) {
  return `rahl-backup-${b.mac.replace(/:/g, "")}-${stamp(new Date(b.taken))}.bin`;
}

// ---- server files ----

async function fetchManifest(device) {
  const r = await fetch(`/v1/manifest/${device}/${CHANNEL}`, { cache: "no-cache" });
  if (r.status === 404) return null;
  if (!r.ok) throw new Error(`manifest ${device}: HTTP ${r.status}`);
  return parseManifest(await r.text());
}

/** Downloads a published file into memory and checks its size and SHA-256. */
async function download(device, m, progressId, statusId, what) {
  const r = await fetch(`/v1/files/${device}/${m.build}/${m.file}`);
  if (!r.ok) throw new Error(`${what}: HTTP ${r.status}`);
  const buf = new Uint8Array(m.size);
  const reader = r.body.getReader();
  let got = 0;
  for (;;) {
    const { done: end, value } = await reader.read();
    if (end) break;
    if (got + value.length > m.size) throw new Error(`${what} is larger than its manifest says`);
    buf.set(value, got);
    got += value.length;
    progress(progressId, got / m.size);
    note(statusId, `Downloading ${what}: ${mb(got)} of ${mb(m.size)}`);
  }
  if (got !== m.size) throw new Error(`${what} is incomplete (${got} of ${m.size} bytes)`);
  if ((await sha256(buf)) !== m.sha256) throw new Error(`${what} failed its SHA-256 check; try again`);
  return buf;
}

async function loadManifests() {
  try {
    const [pack, ...builds] = await Promise.all(["pack-x4", ...D.models].map(fetchManifest));
    S.manifests = { pack };
    D.models.forEach((id, i) => { S.manifests[id] = builds[i]; });
    const m = builds.find(Boolean);
    $("latest").textContent = m
      ? `Newest build: ${m.version}${m.date ? ", " + m.date.slice(0, 10) : ""}`
      : "No build has been published yet.";
  } catch (e) {
    $("latest").textContent = "Could not reach the update server: " + e.message;
  }
  refresh();
}

// ---- 1. connect ----

async function connect() {
  // Nothing from an earlier device may survive into this one.
  S.mac = null;
  S.backup = null;
  S.locked = [];
  showBackup();
  status("connect-status", `Choose the ${D.name} in the list (it may be called “USB JTAG/serial debug unit”)…`);
  const port = await navigator.serial.requestPort({ filters: [{ usbVendorId: ESPRESSIF_VID }] });
  status("connect-status", "Connecting…");
  const transport = new Transport(port, false);
  const loader = new ESPLoader({ transport, baudrate: BAUD, romBaudrate: 115200, terminal, debugLogging: false });
  // The loader is published in S only once every check below has run, so a
  // failure halfway leaves no device that flash actions could write to.
  let checked;
  try {
    checked = await inspect(loader);
  } catch (e) {
    await transport.disconnect().catch(() => {});
    throw e;
  }
  Object.assign(S, { port, transport, loader, ...checked });
  showDevice();
  if (S.locked.length) {
    status("connect-status", "Nothing will be written: " + S.locked.join("; ") + ". See “If something goes wrong”.", "err");
    report("connect", false, { error: "locked: " + S.locked.join("; ") });
  } else {
    status("connect-status", "Connected.", "ok");
    done("step-connect");
    report("connect", true);
  }
  showBackup();
}

/** Chip, MAC, lock state and stored backup of a freshly connected device. */
async function inspect(loader) {
  await loader.main("default_reset");
  const chip = loader.chip.CHIP_NAME;
  if (chip !== "ESP32-S3") {
    throw new Error(chip === "ESP32-C3"
      ? `This is an X4 or X3 (ESP32-C3). This page is for the ${D.long} only.`
      : `Unexpected chip ${chip}. This page is for the ${D.long} only.`);
  }
  const mac = await loader.chip.readMac(loader);
  if (!/^([0-9a-f]{2}:){5}[0-9a-f]{2}$/.test(mac)) throw new Error(`Could not read the ${D.name}'s MAC address (${mac}).`);

  // Same refusals as flash.py's security_ok, and it fails closed.
  const locked = [];
  if (loader.secureDownloadMode) locked.push("secure download mode is on");
  try {
    const sec = await loader.getSecurityInfo();
    if (sec.parsedFlags.SECURE_BOOT_EN) locked.push("secure boot is on (unsigned firmware won't boot)");
    let bits = sec.flashCryptCnt & 0x7, n = 0;
    while (bits) { n += bits & 1; bits >>= 1; }
    if (n % 2 === 1) locked.push("flash encryption is on (plain firmware would not boot)");
    if (sec.parsedFlags.SECURE_DOWNLOAD_ENABLE) locked.push("download mode is restricted");
  } catch (e) {
    locked.push("its security state could not be read (" + e.message + ")");
  }
  const size = await loader.detectFlashSize().catch(() => undefined);
  if (size && size !== "16MB") locked.push(`its flash is ${size}, not the ${D.name}'s 16 MB`);
  // The partition table tells the two readers apart (both are ESP32-S3).
  // The Picco page needs the vendor's exact table; the X4 page refuses a
  // Picco and leaves other tables to installPlan, as before.
  if (!locked.length) {
    const found = deviceOfTable((await loader.readFlash(TABLE_OFF, TABLE_LEN)).slice(0, TABLE_LEN));
    if (found !== D.id && (found || D.id === "picco")) {
      throw new Error(found
        ? `This is a ${DEVICES[found].long}, and this page is for the ${D.long}. Use the link at the top of the page. Nothing was written.`
        : "This doesn't have the BOOX Picco's partition table. Nothing was written.");
    }
  }
  const stored = await storedBackups(mac);
  const backup = stored.length ? { ...stored[0], source: "Backup in this browser" } : null;
  return { mac, locked, backup };
}

async function disconnect() {
  const t = S.transport;
  S.transport = S.loader = S.port = S.mac = S.backup = null;
  S.locked = [];
  if (t) await t.disconnect().catch(() => {});
  done("step-connect", false);
  $("device").hidden = true;
  refresh();
}

function showDevice() {
  const rows = [
    ["Chip", `ESP32-S3 (${D.long})`],
    ["MAC", S.mac],
    ["Lock", S.locked.length ? "locked: " + S.locked.join("; ") : "unlocked"],
  ];
  const dl = $("device");
  dl.replaceChildren(...rows.flatMap(([k, v]) => {
    const dt = document.createElement("dt"); dt.textContent = k;
    const dd = document.createElement("dd"); dd.textContent = v;
    return [dt, dd];
  }));
  dl.hidden = false;
}

function showBackup() {
  if (!S.backup) {
    status("backup-status", S.loader ? `No backup of this ${D.name} yet.` : "");
    done("step-backup", false);
  } else {
    status("backup-status", describeBackup(S.backup) + ".", "ok");
    done("step-backup");
    const installed = modelOf(S.backup.data);
    const pick = installed && document.querySelector(`input[name="model"][value="${installed}"]`);
    if (pick && !document.querySelector('input[name="model"]:checked')) pick.checked = true;
  }
  refresh();
}

// ---- 2. backup ----

async function backup() {
  const loader = S.loader;
  const buf = new Uint8Array(FLASH_SIZE);
  const md5 = new SparkMD5.ArrayBuffer();
  const t0 = Date.now();
  for (let off = 0; off < FLASH_SIZE; off += READ_CHUNK) {
    const n = Math.min(READ_CHUNK, FLASH_SIZE - off);
    const chunk = await loader.readFlash(off, n);
    if (chunk.length < n) throw new Error(`short read at ${off.toString(16)}`);
    const part = chunk.slice(0, n);
    buf.set(part, off);
    md5.append(part.buffer);
    const frac = (off + n) / FLASH_SIZE;
    progress("backup-progress", frac);
    const left = ((Date.now() - t0) / frac - (Date.now() - t0)) / 1000;
    note("backup-status", `Reading the flash: ${mb(off + n)} of 16 MB, about ${Math.ceil(left / 60)} min left`);
  }
  status("backup-status", "Checking the backup against the device…");
  const local = md5.end();
  const device = (await loader.flashMd5sum(0, FLASH_SIZE)).toLowerCase();
  if (local !== device) {
    throw new Error("The backup doesn't match the device (bad cable or port?). It was not kept. Try again.");
  }
  const slots = slotKinds(buf, D);
  const rec = {
    mac: S.mac, taken: new Date().toISOString(), sha256: await sha256(buf), slots,
    pristine: !slots.includes("rahl"), data: buf,
  };
  const kept = await storeBackup(rec);
  S.backup = { ...rec, source: "Backup" };
  saveFile(buf, backupName(rec));
  progress("backup-progress", null);
  showBackup();
  status("backup-status", `${describeBackup(S.backup)}. Saved to your Downloads as ${backupName(rec)}` +
    (kept ? " and kept in this browser." : ". This browser couldn't keep a copy, so keep that file."), "ok");
  report("backup", true);
}

async function useBackupFile(file) {
  const data = new Uint8Array(await file.arrayBuffer());
  if (data.length !== FLASH_SIZE) throw new Error(`${file.name} is ${data.length} bytes, not a 16 MB ${D.name} backup.`);
  if (data[0] !== 0xe9) throw new Error(`${file.name} doesn't start with a bootloader: not a flash backup.`);
  const mac = macFromName(file.name);
  if (mac && mac !== S.mac) {
    throw new Error(`${file.name} is from another ${D.name} (${mac}); this one is ${S.mac}. A backup only belongs on its own device.`);
  }
  if (!mac && !confirm(`${file.name} doesn't say which ${D.name} it came from. Use it only if it's a backup of this one (${S.mac}). Use it?`)) {
    return;
  }
  if (D.id === "picco" && deviceOfTable(data.subarray(TABLE_OFF, TABLE_OFF + TABLE_LEN)) !== D.id) {
    throw new Error(`${file.name} is not a backup of a BOOX Picco.`);
  }
  const slots = slotKinds(data, D);
  S.backup = {
    mac: S.mac, taken: new Date(file.lastModified).toISOString(), sha256: await sha256(data), slots,
    pristine: !slots.includes("rahl"), data, source: file.name,
  };
  await storeBackup(S.backup);
  showBackup();
}

// ---- 3. install ----

async function install() {
  const model = chosenModel();
  const b = S.backup;
  if (b.mac !== S.mac) throw new Error(`The backup is from another ${D.name} (${b.mac}); back this one up first. Nothing was written.`);
  const installed = modelOf(b.data);
  if (installed && installed !== model &&
      !confirm(`The backup shows this ${D.name} running the ${MODEL_NAMES[installed]} build of Raḥl, but you picked ${MODEL_NAMES[model]}. Install the ${MODEL_NAMES[model]} build anyway?`)) {
    return;
  }
  const m = (await fetchManifest(model)) || S.manifests[model];
  if (!m) throw new Error("No build is published for this model yet.");
  const fw = await download(model, m, "install-progress", "install-status", `Raḥl ${m.version}`);
  if (fw[0] !== 0xe9) throw new Error("The download is not an ESP32 app image.");
  const builtFor = modelOf(fw);
  if (builtFor !== model) {
    throw new Error(builtFor
      ? `The download is the ${MODEL_NAMES[builtFor]} build, not ${MODEL_NAMES[model]}. Nothing was written.`
      : `The download doesn't say which model it's for. Nothing was written.`);
  }
  const plan = installPlan(b.data, fw.length, D);
  const [off] = D.slots[plan.slot];
  const files = [{ data: fw, address: off }];
  if (D.selector) files.unshift({ data: otadataImage(plan.slot), address: OTADATA_OFF });
  log(`install ${model} ${m.version} (${fw.length} B) into app${plan.slot} at 0x${off.toString(16)}` +
      (D.selector ? `; stock stays in app${plan.stock}; selector -> app${plan.slot}` : ""));
  await writeFiles(files, "install-progress", "install-status",
    plan.replaces ? "Replacing the earlier Raḥl" : "Writing Raḥl");
  status("install-status", `Restarting the ${D.name}…`);
  await S.loader.after("hard_reset");
  await disconnect();
  progress("install-progress", null);
  status("install-status", D.selector
    ? `Raḥl ${m.version} is installed (app${plan.slot}; the stock firmware stays in app${plan.stock}). ` +
      "The X4 restarts into it. If the card has no Quran yet, do step 4."
    : `Raḥl ${m.version} is installed. If the Picco doesn't start by itself, unplug it and press Power. ` +
      "If the card has no Quran yet, do step 4.", "ok");
  done("step-install");
  report("install", true, { device: model, build: m.build });
}

/** writeFlash with overall progress and the device's MD5 check of each file. */
async function writeFiles(files, progressId, statusId, what) {
  const total = files.reduce((n, f) => n + f.data.length, 0);
  const before = files.map((_, i) => files.slice(0, i).reduce((n, f) => n + f.data.length, 0));
  await S.loader.writeFlash({
    fileArray: files,
    flashMode: "keep",
    flashFreq: "keep",
    flashSize: "keep",
    eraseAll: false,
    compress: true,
    reportProgress: (i, written, size) => {
      const frac = (before[i] + (size ? (written / size) * files[i].data.length : 0)) / total;
      progress(progressId, frac);
      note(statusId, `${what}: ${Math.round(frac * 100)}%`);
    },
    calculateMD5Hash: (image) => SparkMD5.ArrayBuffer.hash(image.slice().buffer),
  });
}

// ---- restore ----

/** Whether restoring `b` gives a reader that starts. The X4 keeps its stock
 * slot; the Picco's one app must be whole, which a backup taken after an
 * interrupted write is not. */
async function restorable(b) {
  if (D.selector) return true;
  const [off, len] = D.slots[0];
  const why = await imageError(b.data.subarray(off, off + len));
  if (why) log(`backup from ${b.taken} not used for restoring: its app is ${why}`);
  return !why;
}

async function restore() {
  let b = S.backup && S.backup.pristine && (await restorable(S.backup)) ? S.backup : null;
  if (!b) {
    for (const r of await storedBackups(S.mac)) {
      if (!r.pristine || !(await restorable(r))) continue;
      b = { ...r, source: "Backup in this browser" };
      break;
    }
  }
  if (!b) {
    throw new Error("There's no intact backup of this reader from before Raḥl was installed. Choose that file in step 2 (Use a backup file).");
  }
  if (b.mac !== S.mac) throw new Error(`That backup is from another ${D.name} (${b.mac}); this one is ${S.mac}. Nothing was written.`);
  if (slotKinds(b.data, D).includes("rahl")) throw new Error("That backup already holds Raḥl; restoring it would not bring stock back.");
  if (!confirm(`Restore the stock firmware from the ${describeBackup(b)}?`)) return;
  if (!D.selector) installPlan(b.data, 0, D);  // throws unless it is this kind of reader's
  const files = D.selector ? [{ data: b.data.slice(OTADATA_OFF, OTADATA_OFF + OTADATA_LEN), address: OTADATA_OFF }] : [];
  for (const [off, len] of D.slots) files.push({ data: b.data.slice(off, off + len), address: off });
  await writeFiles(files, "restore-progress", "restore-status", "Writing the stock firmware back");
  await S.loader.after("hard_reset");
  await disconnect();
  progress("restore-progress", null);
  status("restore-status", D.selector
    ? "The stock boot selector and app slots are back. The X4 restarts into the stock firmware."
    : "The software from your backup is back. If the Picco doesn't start by itself, unplug it and press Power.", "ok");
  report("restore", true);
}

// ---- 4. card ----

async function card() {
  const root = await window.showDirectoryPicker({ id: "rahl-card", mode: "readwrite" });
  if (root.name.toLowerCase() === "quran") {
    throw new Error("That's the quran folder. Choose the card itself (the drive), one level up.");
  }
  const names = [];
  for await (const [name] of root.entries()) names.push(name);
  const cardLike = names.some((n) => ["quran", "rahl", "midad", "System Volume Information"].includes(n)) || names.length <= 40;
  if (!cardLike && !confirm(`“${root.name}” doesn't look like the reader's card (${names.length} items, no quran or rahl folder). Copy the Quran into it anyway?`)) {
    return;
  }
  let m = S.manifests.pack || (await fetchManifest("pack-x4"));
  if (!m) throw new Error("The Quran pack isn't published on this server yet.");
  const zip = await download("pack-x4", m, "card-progress", "card-status", "the Quran pack");
  status("card-status", "Unpacking…");
  const entries = Object.entries(fflate.unzipSync(zip))
    .map(([name, data]) => ({ parts: safePackPath(name), data, name }))
    .filter((e) => e.parts);
  if (!entries.some((e) => e.name === "quran/pack.idx")) throw new Error("The pack has no quran/pack.idx.");

  const { written, same, removed } = await writePack(root, entries, (doneBytes, total, w, s) => {
    progress("card-progress", doneBytes / total);
    note("card-status", `Copying the Quran: ${mb(doneBytes)} of ${mb(total)} (${w} written, ${s} already there)`);
  });
  progress("card-progress", null);
  status("card-status", `The Quran is on the card (pack of build ${m.build}): ${written} files written, ${same} already up to date` +
    (removed ? `, ${removed} old ones removed` : "") + ". Eject the card before unplugging the reader.", "ok");
  done("step-card");
  report("card", true, { device: "pack-x4", build: m.build });
}

// ---- wiring ----

function init() {
  if (!navigator.serial || !window.showDirectoryPicker) $("unsupported").hidden = false;
  $("agree").onchange = refresh;
  $("connect").onclick = () => run("connect-status", connect, "connect");
  $("disconnect").onclick = () => run("connect-status", async () => { await disconnect(); status("connect-status", "Disconnected."); });
  $("backup").onclick = () => run("backup-status", backup, "backup");
  $("backup-file").onchange = (ev) => {
    const f = ev.target.files[0];
    ev.target.value = "";
    if (f) run("backup-status", () => useBackupFile(f));
  };
  $("backup-save").onclick = () => S.backup && saveFile(S.backup.data, backupName(S.backup));
  for (const r of document.querySelectorAll('input[name="model"]')) r.onchange = refresh;
  $("install").onclick = () => run("install-status", install, "install");
  $("restore").onclick = () => run("restore-status", restore, "restore");
  $("card").onclick = () => run("card-status", card, "card");
  if (navigator.serial) {
    navigator.serial.addEventListener("disconnect", (ev) => {
      if (S.port && ev.target === S.port && !S.busy) {
        disconnect();
        status("connect-status", "The reader was unplugged or restarted. Connect again to go on.");
      }
    });
  }
  window.addEventListener("beforeunload", (ev) => { if (S.busy) { ev.preventDefault(); ev.returnValue = ""; } });
  refresh();
  loadManifests();
}

init();
