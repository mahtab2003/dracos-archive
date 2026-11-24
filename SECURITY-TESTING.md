# dracOS — Security & Break-It Testing (per-phase gate)

A phase is **DONE** only when ALL of these exist (plan §2 rule 4, §11):
1. **Build** passes clean (zero warnings) on the VPS.
2. **Functional tests** pass — unit + integration, with real counts recorded in the phase report.
3. **Adversarial break-it pass** — deliberate attempts to break what the phase built; every issue found is fixed and re-tested before moving on.
4. **Cybersecurity review** — attack-surface list for the phase, dependency CVE scan, fuzz targets for every new parser, secrets scan of the tree.
5. **Phase report** in `docs/` with real numbers (tests passed/failed, break-it cases, findings fixed) — never "tested, works".
6. **Git commit** (local) of the phase's tree.

## Standing break-it catalogue (applied per phase as relevant)
- Power-cut during install/upgrade; corrupt package / corrupt repo index; unsigned-package injection against the repo; tampered signed metadata must FAIL verification.
- Full disk; bad fstab; killed PID 1 children; malformed network input.
- Privilege-escalation attempts against `dracdo` / privilege prompts; rollback abuse.
- Secrets: private keys never enter git (`.keys/` is gitignored, 600 perms); repo signing key never leaves the build host / local key store; WireGuard private keys are never read into reports.

## Phase 0 checks
- Repo index signature verifies with the project public key.
- Tamper test: flipping one byte in the signed index must make verification FAIL.
- Inventory is read-only: post-setup home listing re-checked against the pre-setup inventory to confirm nothing pre-existing was removed or altered.
