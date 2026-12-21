export interface Note {
  id: number;
  text: string;
  createdAt: string;
}

export function addNote(notes: Note[], text: string, now: Date = new Date()): Note[] {
  const id = notes.length ? Math.max(...notes.map((n) => n.id)) + 1 : 1;
  return [...notes, { id, text, createdAt: now.toISOString() }];
}

export function listNotes(notes: Note[]): Note[] {
  return [...notes].sort((a, b) => b.createdAt.localeCompare(a.createdAt));
}
