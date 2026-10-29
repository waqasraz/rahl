# PlatformIO pre-build script: build the quran-x4 Rust static library for the
# environment's chip and add it to the link.
#
# ESP32-S3 (Xtensa) needs Espressif's Rust fork. It is used from a local
# `esp` rustup toolchain when one exists, otherwise from the
# espressif/idf-rust Docker image (the route on a Windows PC without MSVC,
# which the Xtensa toolchain's Windows build needs for its build scripts).
# ESP32-C3 (RISC-V) builds with stock stable Rust.
#
# Set MIDAD_RUST=skip to link whatever library is already in target/.
import os
import shutil
import subprocess
import sys

Import("env")

mcu = env.BoardConfig().get("build.mcu", "esp32")
project = env["PROJECT_DIR"]
repo = os.path.abspath(os.path.join(project, ".."))

if mcu == "esp32s3":
    triple = "xtensa-esp32s3-none-elf"
    target_dir = "target/xtensa"
    xtensa = True
elif mcu == "esp32c3":
    triple = "riscv32imc-unknown-none-elf"
    target_dir = "target/riscv"
    xtensa = False
else:
    sys.exit("link_rust.py: unsupported MCU %s" % mcu)

lib_dir = os.path.join(repo, target_dir, triple, "release")
lib_path = os.path.join(lib_dir, "libquran_x4.a")

cargo_args = [
    "build", "--release", "-p", "quran-x4", "--no-default-features",
    "--target", triple, "--target-dir", target_dir,
]
if xtensa:
    cargo_args += ["-Z", "build-std=core,alloc"]


def have_esp_toolchain():
    rustup = shutil.which("rustup")
    if not rustup:
        return False
    r = subprocess.run([rustup, "run", "esp", "rustc", "--version"], capture_output=True, text=True)
    return r.returncode == 0


def run(cmd, cwd):
    print("link_rust.py:", " ".join(cmd))
    r = subprocess.run(cmd, cwd=cwd)
    if r.returncode != 0:
        sys.exit("link_rust.py: Rust build failed (%d)" % r.returncode)


def build():
    cargo = shutil.which("cargo") or os.path.expanduser("~/.cargo/bin/cargo")
    if not xtensa:
        run([cargo] + cargo_args, repo)
        return
    if have_esp_toolchain():
        run([cargo, "+esp"] + cargo_args, repo)
        return
    docker = shutil.which("docker")
    if not docker:
        sys.exit("link_rust.py: ESP32-S3 needs the `esp` Rust toolchain (espup) or Docker; neither found")
    cmd = [docker, "run", "--rm", "-v", "%s:/work" % repo, "-w", "/work",
           "espressif/idf-rust:esp32s3_latest", "cargo", "+esp"] + cargo_args
    run(cmd, repo)


if os.environ.get("MIDAD_RUST", "") != "skip":
    build()
if not os.path.exists(lib_path):
    sys.exit("link_rust.py: %s missing" % lib_path)

env.Append(LIBPATH=[lib_dir], LIBS=["quran_x4"])
# The library's compiler-rt and the toolchain's libgcc overlap; keep libgcc
# last so the linker takes whichever resolves first without complaint.
env.Append(LINKFLAGS=["-Wl,--allow-multiple-definition"])
