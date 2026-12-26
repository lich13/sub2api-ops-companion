#!/usr/bin/env python3
"""Audit both lockfiles; every reported vulnerability blocks."""
from __future__ import annotations

import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def review(report: dict, exit_code: int) -> list[dict]:
    settings = report["settings"]
    if any(settings.get(key) for key in ("ignore", "target_arch", "target_os", "severity")):
        raise ValueError("audit must not ignore advisories or filter findings")
    vulnerabilities = report["vulnerabilities"]
    findings = vulnerabilities["list"]
    if not isinstance(findings, list) or vulnerabilities["count"] != len(findings):
        raise ValueError("invalid audit finding count")
    if vulnerabilities["found"] != bool(findings) or exit_code != int(bool(findings)):
        raise ValueError("audit execution did not complete normally")
    return findings


def main() -> int:
    failed = False
    for relative in ("server/Cargo.lock", "desktop/src-tauri/Cargo.lock"):
        try:
            result = subprocess.run(
                ["cargo", "audit", "--file", str(ROOT / relative), "--json"],
                cwd=ROOT, capture_output=True, text=True, check=False,
            )
            report = json.loads(result.stdout)
            blocked = review(report, result.returncode)
            for finding in blocked:
                print(f"FAIL {relative}: {finding['advisory']['id']} {finding['package']['name']} {finding['package']['version']}")
            for warnings in report.get("warnings", {}).values():
                for warning in warnings:
                    print(f"WARN {relative}: {warning.get('kind', 'advisory')} {warning['package']['name']} {warning['package']['version']}")
            if not blocked:
                print(f"PASS {relative}: no unresolved vulnerable dependencies")
            failed |= bool(blocked)
        except (OSError, ValueError, KeyError, TypeError):
            print(f"FAIL {relative}: dependency audit could not be verified")
            failed = True
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
