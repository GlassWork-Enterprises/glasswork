import { describe, expect, it } from "vitest";
import { addNote, listNotes } from "../src/notes.js";

describe("notes", () => {
  it("assigns incrementing ids", () => {
    const a = addNote([], "first", new Date("2026-01-01T00:00:00Z"));
    const b = addNote(a, "second", new Date("2026-01-02T00:00:00Z"));
    expect(b.map((n) => n.id)).toEqual([1, 2]);
  });

  it("lists newest first", () => {
    const a = addNote([], "first", new Date("2026-01-01T00:00:00Z"));
    const b = addNote(a, "second", new Date("2026-01-02T00:00:00Z"));
    expect(listNotes(b)[0].text).toBe("second");
  });
});
