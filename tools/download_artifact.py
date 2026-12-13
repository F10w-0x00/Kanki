#!/usr/bin/env python3
"""
tools/download_artifact.py
Downloads the latest CI-built kanki-armel artifact (or a specified run/artifact)
from GitHub Actions using tempfile.TemporaryDirectory for guaranteed cleanup.
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import zipfile

DEFAULT_REPO = "F10w-0x00/Kanki"
DEFAULT_ARTIFACT = "kanki-armel"


def get_github_token():
    for env_key in ("GITHUB_TOKEN", "GH_TOKEN"):
        val = os.environ.get(env_key, "").strip()
        if val:
            return val
    try:
        p = subprocess.Popen(
            ["git", "credential", "fill"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        out, _ = p.communicate(input="protocol=https\nhost=github.com\n\n", timeout=10)
        for line in out.splitlines():
            if line.startswith("password="):
                return line.split("=", 1)[1].strip()
    except (OSError, subprocess.SubprocessError):
        pass
    return ""


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, hdrs, newurl):
        return None


def http_get_json(url, headers, timeout=30, retries=3):
    last_err = None
    for attempt in range(retries):
        try:
            req = urllib.request.Request(url, headers=headers)
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except Exception as exc:
            last_err = exc
            if attempt + 1 < retries:
                time.sleep(1.5)
    raise last_err


def download_artifact_zip(download_url, headers, dest_zip_path, timeout=60, retries=3):
    """Resolve GitHub 302 redirect without leaking Authorization header and stream to dest_zip_path."""
    opener = urllib.request.build_opener(_NoRedirect)
    last_err = None
    for attempt in range(retries):
        try:
            dl_req = urllib.request.Request(download_url, headers=headers)
            redirect_url = None
            try:
                with opener.open(dl_req, timeout=timeout) as resp:
                    redirect_url = resp.getheader("Location")
            except urllib.error.HTTPError as e:
                if e.code in (301, 302, 303, 307, 308):
                    redirect_url = e.headers.get("Location")
                else:
                    raise
            if not redirect_url:
                raise RuntimeError("Could not resolve GitHub artifact redirect URL.")

            req2 = urllib.request.Request(redirect_url, headers={"User-Agent": "kanki-downloader"})
            with urllib.request.urlopen(req2, timeout=timeout) as resp2, open(dest_zip_path, "wb") as f:
                while True:
                    chunk = resp2.read(256 * 1024)
                    if not chunk:
                        break
                    f.write(chunk)
            return
        except Exception as exc:
            last_err = exc
            if os.path.exists(dest_zip_path):
                try:
                    os.remove(dest_zip_path)
                except OSError:
                    pass
            if attempt + 1 < retries:
                time.sleep(1.5)
    raise last_err


def safe_extract_zip(zip_path, dest_dir):
    """Extract zip_path into dest_dir while blocking path-traversal entries."""
    dest_real = os.path.realpath(dest_dir)
    extracted = []
    with zipfile.ZipFile(zip_path, "r") as zf:
        bad = zf.testzip()
        if bad is not None:
            raise RuntimeError(f"Corrupt zip entry detected: {bad}")
        for info in zf.infolist():
            target = os.path.realpath(os.path.join(dest_real, info.filename))
            if os.path.commonpath([dest_real, target]) != dest_real:
                raise RuntimeError(f"Unsafe zip member path blocked: {info.filename}")
        zf.extractall(dest_real)
        extracted = zf.namelist()
    return extracted


def parse_args(argv=None):
    repo_root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    parser = argparse.ArgumentParser(
        description="Download Kanki build artifact from GitHub Actions with guaranteed temp cleanup."
    )
    parser.add_argument(
        "run_id",
        nargs="?",
        default=None,
        help="Optional GitHub Actions run ID (defaults to latest successful run).",
    )
    parser.add_argument(
        "--repo",
        default=DEFAULT_REPO,
        help=f"GitHub owner/repo (default: {DEFAULT_REPO}).",
    )
    parser.add_argument(
        "--artifact",
        default=DEFAULT_ARTIFACT,
        help=f"Artifact name to download (default: {DEFAULT_ARTIFACT}).",
    )
    parser.add_argument(
        "--out-dir",
        default=os.path.join(repo_root, "build"),
        help="Destination directory for extracted artifact files (default: <repo>/build).",
    )
    parser.add_argument(
        "--timeout",
        type=int,
        default=60,
        help="HTTP timeout in seconds (default: 60).",
    )
    return parser.parse_args(argv)


def main(argv=None):
    args = parse_args(argv)
    token = get_github_token()
    headers = {
        "User-Agent": "kanki-downloader",
        "Accept": "application/vnd.github+json",
    }
    if token:
        headers["Authorization"] = f"Bearer {token}"

    if args.run_id:
        run_id = str(args.run_id)
    else:
        list_url = (
            f"https://api.github.com/repos/{args.repo}/actions/runs"
            "?status=success&per_page=1"
        )
        data0 = http_get_json(list_url, headers, timeout=args.timeout)
        runs = data0.get("workflow_runs", [])
        if not runs:
            print(f"[ERROR] No successful workflow runs found for {args.repo}.", file=sys.stderr)
            return 1
        run_id = str(runs[0]["id"])

    print(f"Fetching artifact '{args.artifact}' from {args.repo} run ID: {run_id}")
    arts_url = f"https://api.github.com/repos/{args.repo}/actions/runs/{run_id}/artifacts"
    data = http_get_json(arts_url, headers, timeout=args.timeout)
    artifacts = data.get("artifacts", [])

    selected = next(
        (a for a in artifacts if a["name"] == args.artifact and not a.get("expired", False)),
        None,
    )
    if not selected:
        names = [a["name"] for a in artifacts]
        print(
            f"[ERROR] Artifact '{args.artifact}' not found (or expired) in run {run_id}. "
            f"Available: {names}",
            file=sys.stderr,
        )
        return 1

    print(
        f"Downloading {selected['name']} (id={selected['id']}, "
        f"size={selected['size_in_bytes']} bytes)..."
    )

    out_dir = os.path.abspath(args.out_dir)
    os.makedirs(out_dir, exist_ok=True)

    # Guaranteed cleanup of temporary download directory even on network/extract errors
    with tempfile.TemporaryDirectory(prefix="kanki_artifact_") as tmp_dir:
        zip_path = os.path.join(tmp_dir, f"{selected['name']}.zip")
        download_artifact_zip(
            selected["archive_download_url"],
            headers,
            zip_path,
            timeout=args.timeout,
        )
        extracted = safe_extract_zip(zip_path, out_dir)

    print(f"[PASS] Extracted {len(extracted)} file(s) to {out_dir}")
    for name in extracted[:10]:
        print(f"       - {name}")
    if len(extracted) > 10:
        print(f"       ... (+{len(extracted) - 10} more)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
