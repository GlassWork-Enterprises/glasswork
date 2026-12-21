import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { addNote, listNotes, type Note } from "./notes.js";

const FILE = new URL("../notes.json", import.meta.url);

function load(): Note[] {
  return existsSync(FILE) ? (JSON.parse(readFileSync(FILE, "utf8")) as Note[]) : [];
}

const [cmd, ...rest] = process.argv.slice(2);
if (cmd === "add") {
  const notes = addNote(load(), rest.join(" "));
  writeFileSync(FILE, JSON.stringify(notes, null, 2));
  console.log(`added #${notes[notes.length - 1].id}`);
} else if (cmd === "list") {
  for (const n of listNotes(load())) console.log(`#${n.id} ${n.createdAt} ${n.text}`);
} else {
  console.error("usage: notes <add <text>|list>");
  process.exit(2);
}
