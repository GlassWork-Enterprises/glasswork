# GlassSlides accessibility

The core has no UI. It reads what assistive technology needs from a deck
(text, notes, object names, table cells) and writes alt text on the pictures
it adds. GlassWork's slides workspace (`GlassSlidesWorkspace.tsx`) is the
only UI; its rows below describe that host. A citation beginning e2e:
names a GlassWork browser test by its title, which
`apps/desktop/src-tauri/tests/slides_contract_locks.rs` checks. Those tests
run against a mocked host and check names and states, not speech.

This is focused automated evidence, not an accessibility certification.
No screen reader, high-contrast mode or browser and assistive-technology
pairing has been tested by hand.

## Current state

| Workflow | Behaviour | Tested |
| --- | --- | --- |
| Pictures the core adds | `insert_image` requires a description and writes it as the picture's alt text (`descr`); a blank one refuses | `test:a_picture_on_report_slide_one_lands_on_top_with_its_own_media_and_relationship`, `test:invalid_pictures_refuse_the_whole_transaction` |
| Picture description in the UI | Insert > Picture has a "Picture description" field, prefilled from the file name; Insert stays disabled while it is blank | `e2e:GlassSlides inserts a described picture as its own verified change whose ledger row carries no bytes` |
| Slide objects | Each object with a box is a button named "Select" and the object's name, over the slide image, in shape-tree order | `e2e:GlassSlides renders source slides, searches and records a verified versioned edit` |
| Table cells | Each cell of the selected table is a button named by row, column and table | `e2e:GlassSlides picks a table cell on the slide and keeps the frame itself read-only` |
| Selected object text | A text field labelled "Selected shape text" | `e2e:GlassSlides renders source slides, searches and records a verified versioned edit` |
| Speaker notes | A "Speaker notes" disclosure holding a text field of the same label, disabled with a reason when the notes cannot be rewritten | `e2e:GlassSlides adds speaker notes to a slide without a notes page`, `e2e:GlassSlides shows why notes holding links or fields cannot be rewritten` |
| Position and font size | Labelled number fields ("Shape x", "Shape font size") | `e2e:GlassSlides shows where an inherited box comes from and gives the object its own position on save`, `e2e:GlassSlides reviews bounded font-size edits before saving a revision-bound version` |
| Ribbon | Tabs exposed as `tab` roles by name | `e2e:GlassSlides saves edited speaker notes as a verified version that reopens with them` |
| Errors | A refusal shows in an `alert` region | `e2e:GlassSlides refuses stale edits without promoting a version` |
| Comment counts | An icon and a number beside the slide button; the label "2 comments" is an `aria-label` on a plain `<span>` | unverified: `e2e:GlassSlides lists a slide's review comments read-only and selects the object one is on` finds the attribute, not what assistive technology announces |
| Slide image | An `<img>` whose alt text is "Slide", its number and its title | unverified: no test reads the alt text |
| Slide list | Text buttons, each the slide number and the first 80 characters of its title | unverified: tests reach the buttons by test id, not by role or name |

## Gaps

- The slide image's alt text names only the title. A screen reader reaches
  the rest of a slide's text one object at a time, through the object
  buttons and the "Selected shape text" field.
- The current slide is marked with `aria-selected` on a button, which
  assistive technology ignores for that role, and the "Slides" label sits on
  an element with no role. Neither announces which slide is open.
- A slide's comment count has a similar defect: its "2 comments" label is
  an `aria-label` on a plain `<span>`, and ARIA 1.2 forbids naming that
  element's generic role, so assistive technology may read the bare number
  instead.
- The core does not read the alt text of pictures already in a deck, and no
  operation edits alt text. Only pictures GlassSlides adds get one.
- Reading order is shape-tree order, which is also stacking order. Nothing
  shows or changes reading order apart from `set_z_order`, which moves
  both.
- An object without a resolved box, and every group member, has no button,
  so neither keyboard nor mouse can select it.
- Ribbon keyboard behaviour (arrow keys, Home, End) is not tested in slides
  mode.
- A deck's own reading order, alt text, contrast and titles are the
  author's; GlassSlides does not repair them.
