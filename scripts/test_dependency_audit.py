from __future__ import annotations

import json
import subprocess
import unittest
from contextlib import redirect_stdout
from io import StringIO
from unittest.mock import patch

import server_dependency_audit as audit


def unknown_finding(**package_overrides: object) -> dict:
    package = {
        "name": "openssl",
        "version": "0.10.60",
        "source": "registry+https://github.com/rust-lang/crates.io-index",
        "checksum": "fixture-unknown-checksum",
        "dependencies": [],
    }
    package.update(package_overrides)
    return {
        "advisory": {"id": "RUSTSEC-2099-9999"},
        "package": package,
    }


def report_for(findings: list[dict], *, settings: dict | None = None) -> dict:
    return {
        "settings": {
            "ignore": [],
            "target_arch": None,
            "target_os": None,
            "severity": None,
            **(settings or {}),
        },
        "vulnerabilities": {
            "found": bool(findings),
            "count": len(findings),
            "list": findings,
        },
        "warnings": {},
    }


class DependencyAuditTests(unittest.TestCase):
    def test_review_accepts_clean_report(self) -> None:
        self.assertEqual(audit.review(report_for([]), 0), [])

    def test_review_rejects_incomplete_or_inconsistent_reports(self) -> None:
        valid = report_for([])
        malformed_reports = {
            "missing settings": {key: value for key, value in valid.items() if key != "settings"},
            "missing vulnerabilities": {key: value for key, value in valid.items() if key != "vulnerabilities"},
            "missing finding list": {
                **valid,
                "vulnerabilities": {key: value for key, value in valid["vulnerabilities"].items() if key != "list"},
            },
            "count mismatch": {
                **valid,
                "vulnerabilities": {**valid["vulnerabilities"], "count": 1},
            },
            "found mismatch": {
                **valid,
                "vulnerabilities": {**valid["vulnerabilities"], "found": True},
            },
        }

        for label, report in malformed_reports.items():
            with self.subTest(label=label):
                with self.assertRaises((KeyError, TypeError, ValueError)):
                    audit.review(report, 0)

    def test_review_rejects_abnormal_exit_status(self) -> None:
        for findings, exit_code in (([], 1), ([unknown_finding()], 0)):
            with self.subTest(findings=findings, exit_code=exit_code):
                with self.assertRaises(ValueError):
                    audit.review(report_for(findings), exit_code)

    def test_review_rejects_ignore_and_all_finding_filters(self) -> None:
        for key, value in (
            ("ignore", ["RUSTSEC-2099-9999"]),
            ("target_arch", "x86_64"),
            ("target_os", "linux"),
            ("severity", "low"),
        ):
            with self.subTest(setting=key):
                with self.assertRaises(ValueError):
                    audit.review(report_for([], settings={key: value}), 0)

    def test_main_audits_both_lockfiles(self) -> None:
        clean = report_for([])
        responses = [
            subprocess.CompletedProcess([], 0, json.dumps(clean), ""),
            subprocess.CompletedProcess([], 0, json.dumps(clean), ""),
        ]
        output = StringIO()

        with patch.object(audit.subprocess, "run", side_effect=responses) as run:
            with redirect_stdout(output):
                result = audit.main()

        self.assertEqual(result, 0)
        self.assertEqual(run.call_count, 2)
        self.assertEqual(run.call_args_list[0].args[0][:3], ["cargo", "audit", "--file"])
        self.assertEqual(run.call_args_list[1].args[0][:3], ["cargo", "audit", "--file"])
        self.assertIn("PASS server/Cargo.lock", output.getvalue())
        self.assertIn("PASS desktop/src-tauri/Cargo.lock", output.getvalue())

    def test_main_reports_unknown_vulnerability_for_each_lockfile(self) -> None:
        report = report_for([unknown_finding()])
        responses = [
            subprocess.CompletedProcess([], 1, json.dumps(report), ""),
            subprocess.CompletedProcess([], 1, json.dumps(report), ""),
        ]
        output = StringIO()

        with patch.object(audit.subprocess, "run", side_effect=responses):
            with redirect_stdout(output):
                result = audit.main()

        rendered = output.getvalue()
        self.assertEqual(result, 1)
        self.assertIn("FAIL server/Cargo.lock: RUSTSEC-2099-9999 openssl 0.10.60", rendered)
        self.assertIn("FAIL desktop/src-tauri/Cargo.lock: RUSTSEC-2099-9999 openssl 0.10.60", rendered)
        self.assertNotIn("PASS server/Cargo.lock", rendered)
        self.assertNotIn("PASS desktop/src-tauri/Cargo.lock", rendered)


if __name__ == "__main__":
    unittest.main()
