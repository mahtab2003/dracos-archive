#include <stdio.h>
#include <xkbcommon/xkbcommon.h>

/* Diagnostic only: probes libxkbcommon behaviour in the dracOS guest
 * (guest glibc 2.44 + Ubuntu libxkbcommon 1.4.0, no /usr/share/X11/xkb).
 * Built on the VPS host: gcc xkbtest.c -o xkbtest -lxkbcommon
 * Prints ctx pointer, keymap pointer, and DONE; exit 0 on clean run.
 * Used by test-xkb-guest.py, NOT part of the shipped image.
 */
int main(void) {
  struct xkb_context *ctx = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
  printf("ctx=%p\n", (void*)ctx);
  fflush(stdout);
  if (!ctx) { printf("CTX-NULL\n"); fflush(stdout); return 2; }
  struct xkb_rule_names names = { .rules="evdev", .model="pc105", .layout="us", .variant=NULL, .options=NULL };
  struct xkb_keymap *km = xkb_keymap_new_from_names(ctx, &names, XKB_KEYMAP_COMPILE_NO_FLAGS);
  printf("keymap=%p\n", (void*)km);
  fflush(stdout);
  if (km) { struct xkb_state *st = xkb_state_new(km); printf("state=%p\n", (void*)st); fflush(stdout); }
  printf("DONE\n");
  fflush(stdout);
  return 0;
}
