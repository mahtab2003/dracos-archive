#!/bin/bash
# dracOS Phase 1 — cross-toolchain verification (runs on the VPS in ~/dracos).
# Compiles a hello-world for every plan target (C via cross-gcc, Rust via
# rustc --target) and executes each binary (native, or via qemu-user-static
# with QEMU_LD_PREFIX pointing at the cross sysroot for dynamic binaries).
# Exit 0 only if every target compiles AND runs and prints the right line.
set -u
cd ~/dracos
export PATH="$HOME/.cargo/bin:$PATH"
mkdir -p build/phase1/toolchain-test
cd build/phase1/toolchain-test

PASS=0; FAIL=0
ok()   { echo "PASS: $1"; PASS=$((PASS+1)); }
bad()  { echo "FAIL: $1"; FAIL=$((FAIL+1)); }

cat > hello.c <<'EOF'
#include <stdio.h>
int main(void) { printf("hello from %s\n", "dracos"); return 0; }
EOF
cat > hello.rs <<'EOF'
fn main() { println!("hello from dracos"); }
EOF

# --- C toolchains: triple, gcc, qemu runner (empty = run natively) ---
check_c() {
  local name="$1" gcc="$2" runner="$3" prefix="$4"
  if "$gcc" -static -O2 -o "hello-c-$name" hello.c 2>"cc-$name.log"; then
    out=$($runner ./hello-c-$name 2>&1)
    if [ "$out" = "hello from dracos" ]; then ok "C $name ($gcc) builds + runs"; else bad "C $name runs but printed: [$out]"; fi
  else
    bad "C $name compile failed (see cc-$name.log)"; tail -3 "cc-$name.log"
  fi
  file "hello-c-$name" 2>/dev/null | sed 's/^/  /'
}

check_c x86_64  gcc                          ""                  ""
check_c i686    i686-linux-gnu-gcc           ""                  ""
check_c aarch64 aarch64-linux-gnu-gcc        qemu-aarch64-static ""
check_c armv7   arm-linux-gnueabihf-gcc      qemu-arm-static     ""

# --- Rust toolchains (linker forced to the cross-gcc; rustc's default `cc`
# is the x86_64 host compiler and cannot find the target CRT/libs) ---
check_rust() {
  local name="$1" triple="$2" runner="$3" prefix="$4" linker="$5"
  if rustc --target "$triple" -C "linker=$linker" -O -o "hello-rs-$name" hello.rs 2>"rs-$name.log"; then
    if [ -n "$prefix" ]; then out=$(QEMU_LD_PREFIX="$prefix" $runner ./hello-rs-$name 2>&1);
    else out=$($runner ./hello-rs-$name 2>&1); fi
    if [ "$out" = "hello from dracos" ]; then ok "Rust $name ($triple) builds + runs"; else bad "Rust $name runs but printed: [$out]"; fi
  else
    bad "Rust $name compile failed (see rs-$name.log)"; tail -3 "rs-$name.log"
  fi
  file "hello-rs-$name" 2>/dev/null | sed 's/^/  /'
}

check_rust x86_64  x86_64-unknown-linux-gnu          ""                  ""                        cc
# i686 runs under qemu-i386-static: the host has no 32-bit loader
# (/lib/ld-linux.so.2), so a dynamic i686 binary cannot run natively.
check_rust i686    i686-unknown-linux-gnu            qemu-i386-static  /usr/i686-linux-gnu       i686-linux-gnu-gcc
check_rust aarch64 aarch64-unknown-linux-gnu         qemu-aarch64-static /usr/aarch64-linux-gnu   aarch64-linux-gnu-gcc
check_rust armv7   armv7-unknown-linux-gnueabihf     qemu-arm-static     /usr/arm-linux-gnueabihf  arm-linux-gnueabihf-gcc

echo "----------------------------------------"
echo "toolchain-test: PASS=$PASS FAIL=$FAIL"
[ "$FAIL" -eq 0 ]
