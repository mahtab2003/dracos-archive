#!/bin/bash
# Proof round 4 (clean): the /run cache is cleared first and the UUID is
# fetched with -c /dev/null, so NOTHING populates the host default cache.
# If the uid-1001 lookup then prints the device, the answer can only have
# come from /etc/blkid.tab via CACHE_FILE in /etc/blkid.conf.
set -u
D=~/dracos
LOADER="$D/sysroot/x86_64/lib64/ld-linux-x86-64.so.2"
LIBPATH="$D/rootfs-live/x86_64/lib64"
BIN="$D/rootfs-live/x86_64/sbin/blkid"
IMG=/tmp/blkid-proof.img
ETC=/tmp/blkid-proof-etc
ETC_EMPTY=/tmp/blkid-proof-etc-empty
rm -rf "$IMG" "$ETC" "$ETC_EMPTY"
mkdir -p "$ETC" "$ETC_EMPTY"
LOOP=""
cleanup() { [ -n "$LOOP" ] && sudo losetup -d "$LOOP" 2>/dev/null; rm -rf "$IMG" "$ETC" "$ETC_EMPTY"; }
trap cleanup EXIT
sudo rm -f /run/blkid/blkid.tab
echo "--- host default cache cleared; ls /run/blkid:"; ls -l /run/blkid/ 2>&1 || echo "(no /run/blkid dir)"
dd if=/dev/zero of="$IMG" bs=1M count=64 status=none
mkfs.ext4 -q -F "$IMG"
LOOP=$(sudo losetup -f --show "$IMG")
UUID=$(sudo blkid -c /dev/null -s UUID -o value "$LOOP")
echo "LOOP=$LOOP UUID=$UUID (fetched with -c /dev/null, no cache written)"
ls -l /run/blkid/ 2>&1 || echo "(still no /run/blkid dir)"
printf 'CACHE_FILE=/etc/blkid.tab\n' > "$ETC/blkid.conf"
echo "--- MAIN: root probe writes /etc/blkid.tab; lookup as uid 1001:"
sudo unshare -m bash -c "
  set -e
  mount --bind $ETC /etc
  BLKID_FILE=/etc/blkid.tab $LOADER --library-path $LIBPATH $BIN $LOOP
  echo ROOT_PROBE_RC=\$?
  chmod 644 /etc/blkid.tab
  cat /etc/blkid.tab
  setpriv --reuid=1001 --regid=1001 --clear-groups $LOADER --library-path $LIBPATH $BIN -t UUID=$UUID -o device
  echo UID1001_RC=\$?
"
echo "--- after MAIN lookup, host default cache state (must be absent):"
ls -l /run/blkid/ 2>&1 || echo "(no /run/blkid dir — answer came from /etc/blkid.tab)"
echo "--- CONTROL: empty /etc, no blkid.conf, same lookup as uid 1001:"
sudo unshare -m bash -c "
  mount --bind $ETC_EMPTY /etc
  setpriv --reuid=1001 --regid=1001 --clear-groups $LOADER --library-path $LIBPATH $BIN -t UUID=$UUID -o device
  echo CONTROL_RC=\$?
"
echo PROOF4-DONE
