# Kanki Live Kindle Paperwhite 3 Migration & Rollback Runbook

> **Audience**: KPW3 owners migrating an existing live Anki collection (e.g., `D:\anki_data`, `D:\anki_data_test`, or legacy `ranki-dev`) to **Kanki** with **zero data loss**.
> **Target Device**: Jailbroken Amazon Kindle Paperwhite 3 (KPW3 / 7th Gen, FW `5.14.3+`, USB root `/mnt/us`, mounted e.g. as `D:\` on Windows, `/Volumes/Kindle` on macOS, or `/media/$USER/Kindle` on Linux).
> **Golden Rule**: **NEVER** modify, write to, or open any SQLite database on `D:\` directly in read-write mode before a verified, SHA-256-checked local backup exists off the Kindle.

---

## Stage 1: Mandatory Verified Local Backup (Before Any Device Write)

Because KPW3's USB userstore traverses `fuse.fsp -> /dev/loop/0 -> vfat -> eMMC`, SQLite WAL mode stores uncommitted/uncheckpointed reviews across **three coupled files** (`collection.anki2`, `collection.anki2-wal`, and `collection.anki2-shm`). Copying only `collection.anki2` without its `-wal` and `-shm` sidecars loses uncheckpointed reviews!

### 1.1 Create an Off-Kindle Backup Snapshot

Connect your KPW3 via USB (replace `D:\` with your actual Kindle mount point if different) and pick a timestamped backup folder **outside** both `Kanki/` and `D:\` (for example `%USERPROFILE%\Backups\kpw3-pre-kanki-YYYYMMDD`).

**Option A — Automated via `tools/deploy_to_kindle.py --create-backup`** *(copies & SHA-256 verifies all detected `anki_data` + `anki_data_test` files and generates `SHA256SUMS.txt` automatically)*:

```powershell
# Preview first with zero writes:
python tools/deploy_to_kindle.py --dev --dry-run --target D:\ --create-backup "$env:USERPROFILE\Backups\kpw3-pre-kanki"
```

**Option B — Full Manual Backup (Including Legacy `ranki-dev` for Instant Rollback)**:

```powershell
$Stamp  = Get-Date -Format "yyyyMMdd-HHmm"
$Backup = Join-Path $env:USERPROFILE "Backups\kpw3-pre-kanki-$Stamp"
New-Item -ItemType Directory -Force -Path $Backup | Out-Null

# 1. Back up BOTH Anki collections completely (including collection.anki2, -wal, -shm)
foreach ($dir in @("anki_data", "anki_data_test")) {
    $src = Join-Path "D:\" $dir
    if (Test-Path $src) {
        Copy-Item -Recurse -Force $src (Join-Path $Backup $dir)
    }
}

# 2. Back up legacy ranki-dev launcher & extension (for instant rollback)
if (Test-Path "D:\extensions\ranki-dev") {
    Copy-Item -Recurse -Force "D:\extensions\ranki-dev" (Join-Path $Backup "extensions\ranki-dev")
}
if (Test-Path "D:\documents\RAnki_Dev.sh") {
    New-Item -ItemType Directory -Force -Path (Join-Path $Backup "documents") | Out-Null
    Copy-Item -Force "D:\documents\RAnki_Dev.sh" (Join-Path $Backup "documents\RAnki_Dev.sh")
}
```

### 1.2 Verify Backup Integrity (SHA-256 Match)

Confirm every critical SQLite file and sidecar in the backup matches `D:\` byte-for-byte before proceeding:

```powershell
python -c "
import hashlib, os, sys
src_root = r'D:\\'
bak_root = sys.argv[1]
def h(p): return hashlib.sha256(open(p,'rb').read()).hexdigest()
for col in ('anki_data', 'anki_data_test'):
    for fn in ('collection.anki2', 'collection.anki2-wal', 'collection.anki2-shm'):
        sp = os.path.join(src_root, col, fn)
        if os.path.isfile(sp):
            bp = os.path.join(bak_root, col, fn)
            assert os.path.isfile(bp), f'MISSING IN BACKUP: {bp}'
            sh, bh = h(sp), h(bp)
            assert sh == bh, f'HASH MISMATCH {col}/{fn}: {sh} != {bh}'
            print(f'[PASS] {col}/{fn} ({os.path.getsize(sp)} B) sha256={sh[:16]}...')
" "$Backup"
```

Expected live baseline check (from Phase 1 forensic audit):
- `D:\anki_data\collection.anki2`: `1,490,944 B` (verified clean, 0-byte WAL)
- `D:\anki_data_test\collection.anki2` + `collection.anki2-wal` (`45,352 B`) + `collection.anki2-shm` (`32,768 B`)

---

## Stage 2: Safely Checkpoint the Stranded Nov 30 `D:\anki_data_test\collection.anki2-wal`

During the Phase 1 forensic audit of live `D:\`, `D:\anki_data_test\collection.anki2-wal` (`45,352 B`, **11 valid WAL frames / 2 commits**, containing review activity for card `1795684670544`) was left uncheckpointed after a magnetic-cover sleep (`261130:122702` `magclose-frontcover`) under legacy `ranki-dev`.

**Always verify WAL recovery on a copy inside your PC backup first — NEVER test directly on `D:\`!**

### 2.1 Verify WAL Checkpoint on a PC Working Copy (Recommended)

```powershell
$WorkCopy = Join-Path $env:TEMP "kanki-wal-verify"
if (Test-Path $WorkCopy) { Remove-Item -Recurse -Force $WorkCopy }
Copy-Item -Recurse -Force (Join-Path $Backup "anki_data_test") $WorkCopy

python -c "
import os, sqlite3, sys
db = os.path.join(sys.argv[1], 'collection.anki2')
wal = db + '-wal'
print('Before checkpoint: wal_bytes =', os.path.getsize(wal) if os.path.exists(wal) else 0)
conn = sqlite3.connect(db)
before_revlog = conn.execute('SELECT COUNT(*) FROM revlog').fetchone()[0]
row = conn.execute('PRAGMA wal_checkpoint(TRUNCATE);').fetchone()
chk = conn.execute('PRAGMA integrity_check;').fetchone()[0]
after_revlog = conn.execute('SELECT COUNT(*) FROM revlog').fetchone()[0]
conn.close()
wal_after = os.path.getsize(wal) if os.path.exists(wal) else 0
print(f'wal_checkpoint(TRUNCATE) => busy={row[0]}, log={row[1]}, checkpointed={row[2]}')
print(f'integrity_check          => {chk}')
print(f'revlog count             => before={before_revlog}, after={after_revlog}')
print(f'After checkpoint: wal_bytes = {wal_after}')
assert row[0] == 0 and row[1] == row[2], f'Incomplete checkpoint: {row}'
assert chk == 'ok', f'Integrity check failed: {chk}'
assert wal_after == 0, f'WAL not truncated to 0 bytes: {wal_after}'
print('[PASS] Stranded WAL checkpointed cleanly on PC copy (0-byte WAL, integrity_check=ok)!')
" "$WorkCopy"
```

What to verify in the output:
1. `wal_checkpoint(TRUNCATE)` reports `busy=0` and `checkpointed == log` (e.g., `11 == 11`).
2. `integrity_check` returns `ok`.
3. `revlog` count preserves the stranded review (`77 -> 78`, including card `1795684670544`).
4. `collection.anki2-wal` is **`0` bytes** (or absent after close).

### 2.2 Apply the Verified Clean State to `D:\anki_data_test\`

Choose **either**:
- **Path A (On-Device Graceful Flush)**: Safely eject USB, wake legacy `ranki-dev` on KPW3, tap `< Decks` and `Exit` so `ranki-armel` flushes its own WAL cleanly, reconnect USB, and confirm `D:\anki_data_test\collection.anki2-wal` is `0` bytes (or absent).
- **Path B (Replace Test DB from Verified PC Copy)**: Only after Stage 1 backup and Stage 2.1 `[PASS]` above, copy the verified checkpointed `$WorkCopy\collection.anki2` over `D:\anki_data_test\collection.anki2` and remove the now-merged `D:\anki_data_test\collection.anki2-wal` and `D:\anki_data_test\collection.anki2-shm`, then delete `$WorkCopy`. *(Remember to update your backup directory or create a fresh post-checkpoint backup before Stage 3 so `--backup-verified` SHA-256 matches!)*

---

## Stage 3: Deploy `kanki-dev` (`--dev`) First & On-Device KPW3 Acceptance Protocol

**Never deploy directly to production (`--prod` / `D:\anki_data`) until `kanki-dev` passes EVERY acceptance check below on the physical KPW3.**

### 3.1 Deploy `kanki-dev` Safely

```powershell
# 1. Fetch the latest green CI ARMEL binary into build/kanki-armel
python tools/download_artifact.py

# 2. Dry-run first (verifies ELF, KUAL XML/JSON, KMC LF scriptlet, and SHA-256 backup match with 0 device writes)
python tools/deploy_to_kindle.py --dev --dry-run --target D:\ --backup-verified "$Backup"

# 3. Deploy isolated Kanki Dev (writes ONLY D:\extensions\kanki-dev\ and D:\documents\Kanki_Dev.sh)
#    Automatically verifies 0-byte modification on D:\anki_data\ and D:\anki_data_test\!
python tools/deploy_to_kindle.py --dev --target D:\ --backup-verified "$Backup"
```

**Optional — Private Local Font Override Test**:
To keep using personal/proprietary fonts locally without modifying git, copy your personal `.ttf`/`.otf` files from `C:\Users\Felyn\.gemini\antigravity\scratch\ranki\views\fonts\anthropic\` (and/or `SonyReader Ming.ttf`) into `D:\extensions\kanki-dev\user_fonts\`. Never delete the source copies in `ranki\`.

Safely eject KPW3 USB mass storage before launching!

### 3.2 On-Device KPW3 Acceptance Checklist

Launch **`Kanki Dev`** via KUAL (`Kanki Dev -> Launch Kanki Dev`) or your Kindle Library scriptlet (`Kanki_Dev.sh`). Verify **every item** below before promoting to `--prod`:

| # | Acceptance Check | Pass Criterion | Verification Method |
| :-: | :--- | :--- | :--- |
| **1** | **Cold Startup & Deck Browser** | Launches cleanly in `< 5 s`, 0 segfaults, 10-row paginated Deck Browser renders cleanly with IBM Plex (or `user_fonts/` override) + CJK fallback, 0 tofu boxes `□`. | Visual inspection + `logs/kanki.log` |
| **2** | **100-Card Co-Resident RSS & Drift** | Steady-state **`VmRSS <= 40 MiB` (`40,960 kB`)** AND net drift from card 10 -> card 100 **`<= 2 MiB` (`<= 2,048 kB`)**; **0** `<defunct>` zombie processes; **0** WebKit cache files created under `/mnt/us/`. | Via SSH during a 100-card streak:<br>`grep -E 'VmRSS\|VmPeak' /proc/$(pidof kanki-armel)/status`<br>`ps \| grep defunct`<br>`find /mnt/us/extensions/kanki-dev -maxdepth 2` |
| **3** | **Magnetic-Cover Sleep/Wake 0-Byte WAL** | Rate >= 1 card, close the magnetic cover (triggering `powerd` sleep), wait 10 s, open cover, then connect USB (or check via SSH): `/mnt/us/anki_data_test/collection.anki2-wal` MUST be **`0` bytes** (or absent) and `logs/kanki.log` records verified `wal_checkpoint(TRUNCATE)` (`busy=0`). | Check file size on `/mnt/us/anki_data_test/` + `grep -i checkpoint /mnt/us/extensions/kanki-dev/logs/kanki.log` |
| **4** | **E-Ink Refresh & Anti-Ghosting** | Crisp 3 px black press borders (no full-row solid-black flashes); auto full GC16 refresh fires cleanly on card 20 (`refresh_interval_cards=20`); manual Refresh button clears ghosting cleanly; `Bury`/`Suspend` never flash a blank white frame. | Visual check during 20+ card review streak |
| **5** | **Tap Debounce & Hitboxes** | Rapid double-tap on `Show Answer` does **not** submit an accidental rating (`300 ms` debounce); top/bottom bar pills respond reliably near bezel; `Exit` prompts a confirmation modal. | Intentional rapid double-tap test on test deck |
| **6** | **Focus Timer & Modals** | `54×54px` ring renders sharp (`CAIRO_ANTIALIAS_NONE`), starts after card `RENDER_DONE`, pauses (preserving remaining seconds) during `···` menu & Settings, and disables cleanly when `focus_timer_secs=0`. | Visual check + Settings toggle |
| **7** | **MathJax 2.7.9, Long Cards & Images** | Nested TeX, `\ce{}`, `\bbox`, currency `$5–$10`, CJK, and wide tables render cleanly with 0 raw-TeX flash on flip; long cards paginate cleanly on swipe/edge-tap; images show `[Image]` / `[图片]` placeholder with 0 network fetches. | Review STEM / currency / CJK / image test cards |
| **8** | **Settings OSK & DB-Only Sync** | Tapping between Email -> Password -> Server never flickers/closes Kindle OSK; Enter advances/submits; blank-area tap dismisses OSK; DB-only AnkiWeb sync succeeds with 0 media downloads. | Exercise Settings & Sync dialog |
| **9** | **Log & Crash Hygiene** | `logs/kanki.log` (and `logs/kanki.log.prev` after a second launch) exist, stay `<= 512 KiB`, contain **0 segfaults / 0 panics**, and contain **0 plaintext email addresses or `hkey` values**. | Inspect `D:\extensions\kanki-dev\logs\kanki.log` & `kanki.log.prev` after USB reconnect |

### 3.3 Promote to Production (`--prod`)

Only after **all 9 checks above PASS** on `kanki-dev`:

1. Reconnect KPW3 via USB and verify your Stage 1 backup still matches `D:\anki_data\collection.anki2` (or take a fresh backup if `D:\anki_data\` changed).
2. Deploy production Kanki (`D:\extensions\kanki\` + `D:\documents\Kanki.sh`, default `collection_dir=/mnt/us/anki_data`):
   ```powershell
   python tools/deploy_to_kindle.py --prod --target D:\ --backup-verified "$Backup"
   ```
3. Optional:
   - Copy your personal local fonts into `D:\extensions\kanki\user_fonts\` (never committed to git).
   - If migrating your existing AnkiWeb login/server config, copy `hkey` / `sync_server` / preferred `font_size_px` / `language` into `D:\extensions\kanki\config.ini` (ensuring `collection_dir=/mnt/us/anki_data`).
4. Safely eject USB, launch **`Kanki`** (KUAL or `Kanki.sh`), review 3–5 cards, tap `Exit` -> confirm, reconnect USB, and verify `D:\anki_data\collection.anki2-wal` is **`0` bytes** and `D:\extensions\kanki\logs\kanki.log` shows clean shutdown.

---

## Stage 4: Instant Rollback & Optional Legacy `ranki` Storage Cleanup

### 4.1 Instant Rollback Procedure

Because `tools/deploy_to_kindle.py` **never deletes or modifies** legacy `D:\extensions\ranki-dev\`, `D:\documents\RAnki_Dev.sh`, or your off-Kindle PC backup:

1. Connect KPW3 via USB.
2. Remove Kanki launchers if reverting completely:
   - Delete `D:\extensions\kanki\` and `D:\documents\Kanki.sh` (and/or `D:\extensions\kanki-dev\` and `D:\documents\Kanki_Dev.sh`).
3. If your production collection needs restoration for any reason:
   - Delete `D:\anki_data\collection.anki2`, `collection.anki2-wal`, and `collection.anki2-shm` together.
   - Restore the entire `anki_data\` folder from your verified Stage 1 PC backup (`$Backup\anki_data\`) and confirm SHA-256 matches `SHA256SUMS.txt`.
4. Eject USB and launch legacy `RAnki_Dev.sh` (restoring `D:\extensions\ranki-dev\` from `$Backup` first if you previously removed it).

### 4.2 Optional, User-Confirmed Legacy `ranki` Storage Cleanup (~824 MiB Reclaimable)

> **NEVER automated by `deploy_to_kindle.py`.** Perform these deletions **only manually**, **only after** Kanki production has run stably as your daily driver for at least 1–2 weeks, and **only after** confirming everything you care about is safely archived on your PC!

Phase 1 device telemetry identified **`~824 MiB`** of obsolete legacy `ranki` debugging and unused asset clutter on `D:\` (`3.04 GiB` total userstore):

| Legacy Path on `D:\` | Observed Size | Purpose / Why Safe to Reclaim Later |
| :--- | :---: | :--- |
| `D:\ranki_logs\shots\` | `501.1 MiB` | Historical PNG/raw framebuffer debug screenshots from early `ranki` development |
| `D:\anki_data\collection.media\` & `D:\anki_data_test\collection.media\` | `200.2 MiB` | Redundant audio/media files (Kanki is DB-only with images & audio disabled) — *archive on PC or Anki Desktop before deleting!* |
| `D:\anki_data\.assets\` & `D:\anki_data_test\.assets\` | `122.8 MiB` | Legacy external KaTeX/MathJax `.assets` bundles replaced by Kanki's bundled `views/mathjax/` |
| `D:\documents\Nov_13_*.tgz` | `5.4 MiB` | Legacy November crash/debug tarballs |
| `D:\extensions\ranki-dev\`, `D:\documents\RAnki_Dev.sh`, `D:\ranki_logs\` | *(legacy app)* | Retire only after full confidence in production `Kanki` (Stage 1 PC backup remains your rollback copy) |

> **PC Preservation Reminder**: Do **NOT** delete `C:\Users\Felyn\.gemini\antigravity\scratch\ranki\views\fonts\anthropic\` on your PC if you wish to keep your personal Anthropic font files for private on-device `user_fonts/` sideloading.
