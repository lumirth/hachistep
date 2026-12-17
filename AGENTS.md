# Agent guidance

Write the product name as `hachistep` in all copy, including sentence starts and headings.

Treat hachistep as a fresh implementation. Never consult past hachistep implementations,
their documentation, or project memories. Ground decisions in this repository, agreed
requirements, hardware documentation, observations, and the `pw` decompilation.

Before hardware, architecture, interface, or performance work, read `docs/design.md`.
Keep source interpretations and unresolved physical assumptions in `docs/hardware.md`
or beside the mechanism.

Treat complexity as a cost. Existing code, invariants, draft specifications and earlier
proposals need the same justification as new ones: keep one when you can name who relies
on it and the failure it prevents, and otherwise simplify or delete it and measure. Before
adding a mandatory field, validation rule, invariant or abstraction, name the behavior it
preserves, the simplest alternative and what it costs an independent implementation.

Choose the check that can establish the claim. Hardware behavior: hachiware guest programs
and firmware sessions, per `docs/testing.md`. Persistence, file formats and frontend
lifecycles: focused tests beside the code. No tautological or change-detector tests.
Reuse completed checks unless a change, failure, or open concern warrants another run.

Keep docs minimal and useful to their reader. Preserve goals, usage contracts, primary
sources, and nonobvious rationale. Let code explain its own structure. Update the owner
of a topic, consolidate overlap, and fix affected references. Keep progress and individual
validation reports in the task, commits, PRs, or issues. Apply `unslop` and `clean-copy`;
use `writing-for-agents` when editing agent instructions.

Use GitHub Issues through `gh`. Read an issue before ticket work and inspect existing
labels before triage. Use a file with `--body-file` for multiline issue and PR prose.

At substantive milestones, report which guarantees changed, how they were checked,
net production line changes, and what remains uncertain, in the task or PR.
