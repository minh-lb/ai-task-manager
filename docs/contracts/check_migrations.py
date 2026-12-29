"""Check immutable baseline and logical equivalence of design and migrated SQLite schema."""
from hashlib import sha256
from pathlib import Path
import re
import sqlite3

root = Path(__file__).resolve().parents[2]
migrations = root / "migrations"
baseline = migrations / "0001_baseline.sql"
# The initial migration is already deployed. Changes must be additive migrations.
assert sha256(baseline.read_bytes()).hexdigest() == "31fa6661e8a98566b09752d7d865d2a393358e308a19903f88ea8537aa22da7c", "baseline migration changed"
# Preserve quoted literals/identifiers verbatim; ignore only whitespace and SQL comments.
TOKEN = re.compile(r"""'(?:''|[^'])*'|"(?:""|[^"])*"|--[^\n]*|/\*.*?\*/|[A-Za-z_][A-Za-z_0-9]*|[0-9]+(?:\.[0-9]+)?|<>|!=|>=|<=|==|\|\||\S""", re.S)

def tokens(sql):
    return [t for t in TOKEN.findall(sql) if not t.startswith(("--", "/*"))]

def normalize(sql):
    return tuple(tokens(sql))

def table_body(sql):
    # ALTER TABLE appends columns; declaration order is irrelevant, but each column,
    # CHECK, unique/composite/foreign-key expression is compared exactly.
    ts = tokens(sql)
    first, last = ts.index("("), len(ts)-1-ts[::-1].index(")")
    clauses, clause, depth = [], [], 0
    for t in ts[first+1:last]:
        if t == "," and depth == 0:
            clauses.append(tuple(clause))
            clause = []
            continue
        if t == "(":
            depth += 1
        elif t == ")":
            depth -= 1
        clause.append(t)
    assert depth == 0, "invalid table definition"
    clauses.append(tuple(clause))
    return (sorted(clauses), tuple(ts[last+1:]))

assert normalize("CHECK(x='a, b--c')") != normalize("CHECK(x='a,b--c')")
assert table_body("CREATE TABLE t(a INTEGER PRIMARY KEY) WITHOUT ROWID") != table_body("CREATE TABLE t(a INTEGER PRIMARY KEY)")
assert table_body("CREATE TABLE t(a TEXT CHECK(a IN ('a,b','c')), b INTEGER)") == table_body("CREATE TABLE t(b INTEGER, a TEXT CHECK(a IN ('a,b','c')))")

def definitions(db):
    entries = {}
    for kind, name, sql in db.execute("SELECT type,name,sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'"):
        entries[(kind, name)] = table_body(sql) if kind == "table" else normalize(sql)
    assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    assert db.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
    return entries

design = sqlite3.connect(":memory:")
design.executescript((root / "docs/contracts/schema.sql").read_text())
actual = sqlite3.connect(":memory:")
actual.execute("PRAGMA foreign_keys=ON")
for migration in sorted(migrations.glob("*.sql")):
    actual.executescript(migration.read_text())
a, b = definitions(design), definitions(actual)
assert a.keys() == b.keys(), f"schema objects differ: design-only={a.keys()-b.keys()}, migrations-only={b.keys()-a.keys()}"
for k in a:
    assert a[k] == b[k], f"{k}: design={a[k]!r} migrated={b[k]!r}"
print(f"PASS: immutable baseline and {len(a)} equivalent SQLite schema objects")
