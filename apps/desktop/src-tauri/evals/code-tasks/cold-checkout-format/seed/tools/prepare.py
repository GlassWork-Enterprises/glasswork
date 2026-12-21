from pathlib import Path

root = Path(__file__).resolve().parents[1]
(root / "crate/src/generated.rs").write_text("pub const READY: bool = true;\n")
print("Prepared generated source")
