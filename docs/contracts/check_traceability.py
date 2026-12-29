"""Check requirement/acceptance references and test gates; does not run production tests."""
import re
from pathlib import Path

root = Path(__file__).resolve().parents[1]
srs = (root / "SRS.md").read_text(encoding="utf-8")
plan = (root / "IMPLEMENTATION_PLAN.md").read_text(encoding="utf-8")
req_re = r"(?:FR-[A-Z]\d{2}|NFR-\d{2})"
req_ids = re.findall(r"^\| (" + req_re + r") \|", srs, re.M)
assert len(req_ids) == len(set(req_ids)), "duplicate SRS requirement ID"
acceptance = re.findall(r"^\| (AC-\d{2}) \|", srs, re.M)
assert len(acceptance) == len(set(acceptance)), "duplicate acceptance ID"
milestones = set(re.findall(r"^\| (M\d+) \|", plan, re.M))
cases = set(re.findall(r"^\| (T-\d{2})\b", plan, re.M))
matrix = plan.split("## 3. Requirements traceability", 1)[1].split("## 4.", 1)[0]
mapped = []
for row in matrix.splitlines():
    if not row.startswith("|") or not re.search(req_re, row):
        continue
    lhs, implementation, tests = row.strip("|").split("|")
    mapped.extend(re.findall(req_re, lhs))
    referenced_milestones = set(re.findall(r"\bM\d+\b", implementation))
    referenced_cases = set(re.findall(r"\bT-\d{2}\b", tests))
    assert referenced_milestones and referenced_milestones <= milestones, row
    assert referenced_cases and referenced_cases <= cases, row
assert set(mapped) == set(req_ids), f"missing {set(req_ids)-set(mapped)}, unknown {set(mapped)-set(req_ids)}"
assert len(mapped) == len(set(mapped)), "duplicate requirement mapping"
assert {a.replace("AC-", "T-") for a in acceptance} <= cases
assert set(f"M{i}" for i in range(9)) == milestones
assert set(f"T-{i:02}" for i in range(1, 20)) <= cases
print(f"PASS: {len(req_ids)} requirement IDs, {len(acceptance)} acceptance groups, {len(milestones)} milestones, {len(cases)} test cases")
