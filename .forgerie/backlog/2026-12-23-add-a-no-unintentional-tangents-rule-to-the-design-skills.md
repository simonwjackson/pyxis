---
id: 2026-12-23-add-a-no-unintentional-tangents-rule-to-the-design-skills
title: Add a "no unintentional tangents" rule to the design skills
status: To Do
created: 2026-12-23
source: forgerie-suggestion
  01a2a1e8-e802-76c2-b046-688dce2f4edf/4cf94617-ec9c-4725-a4aa-43995d1244d6
---

Simon's words, 2026-12-23: "more often than not, things, often text, but not limited to text, kind of get crammed unnecessarily." He welcomes tension when it is intentional.

Cause found in the skills:
- `intrinsic-design`, rule 6: "Yield in order: space, then readouts, then controls." Space shrinks "down to a declared minimum", but no skill gives a minimum or asks for one.
- `frontend-design` asks for one spacing scale, but not for a smallest gap between text and an edge.
- Renders are checked for text that collides or clips. Text that stands 4 px from an edge passes that check.

Proposed change:
1. Name the fault: a tangent is two edges that nearly touch without meaning to.
2. Give the minimum: the gap between visible letters and any edge is at least the height of their capitals, measured on the render and not on the text box. A label stands nearer to its own item than to the next one.
3. In `intrinsic-design`, say that this minimum does not yield.
4. Ship a small script that measures the gaps on a render. Trochlea's design folder will have a first version.

## Context

### Why
Simon sees text and other elements crammed against edges in most designs. The design skills never set a minimum space, and intrinsic-design says that space gives way first.

### Files
- /home/simonwjackson/.agents/skills/intrinsic-design/SKILL.md
- /home/simonwjackson/.agents/skills/frontend-design/SKILL.md
- /home/simonwjackson/.agents/skills/explore/MAKER.md
- /home/simonwjackson/code/sandbox/prototypes/trochlea-explore/BRIEF-4.md

### Decisions
- Tension on purpose stays allowed; only unintentional tension is a fault
- Gaps are measured from the visible letters, not from CSS boxes

Suggested in Linux/Android YouTube clients (01a2a1e8-e802-76c2-b046-688dce2f4edf), 2026-12-23
