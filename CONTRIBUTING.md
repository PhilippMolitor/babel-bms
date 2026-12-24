# Contributing to BabelBMS

Thanks for wanting to help. Code is only one way to do it: a test on a real battery, a capture from a BMS nobody here owns, a clearer sentence in the docs or a good bug report is worth just as much. You don't need to know Rust or BMS protocols for most of these.

Be kind and patient with each other. Criticise the change, never the person, and assume good intent.

## Ways to help

- **Test on hardware.** Most features have not been confirmed on a real board yet. Tell us in an [issue](https://github.com/PhilippMolitor/babel-bms/issues) what you ran it on and what happened, also when it simply worked.
- **Report a bug.** See [below](#reporting-a-bug) for what to include.
- **Share a capture.** Raw frames from a BMS model or firmware we don't have make its parser better. Say which model and firmware they come from, and remove PINs, Bluetooth addresses and serial numbers you don't want public.
- **Improve the docs or the setup app.** The [demo](https://babel-bms.molitor.dev/?demo) runs without a board, so web app work needs no hardware.
- **Pick something from the [backlog](docs/backlog.md).** Each item says why it matters and how big it is (S, M, L).

## Talk first about bigger changes

Small fixes can go straight to a pull request. Open an issue first for a new BMS, output or board, or a change to how something works for users, so nobody builds something that can't be merged.

These always need the maintainer's decision before you start: the license or a dependency whose license `deny.toml` doesn't allow, the USB vendor and product ID, and the flash layout.

## Reporting a bug

Search the [issues](https://github.com/PhilippMolitor/babel-bms/issues) first, then open one with:

- the board, and the firmware version,
- the BMS brand and model, and whether it is on Bluetooth or UART,
- what you did, what you expected and what happened instead,
- the lines from **Device log** on the setup app's **Log** page, if a board is involved,
- the operating system, or the VESC firmware or display, if the problem shows up there.

Read what you paste before you post it: the Log page's **Messages** view shows the raw lines from the board, which can include your BMS's PIN and Bluetooth address.

## Making a change

1. Fork the repository and create a branch from `main`.
2. Set up the tools as in [Building](docs/development.md#building). `mise install` also installs git hooks that format, check and test your work as you commit and push.
3. Read the [hard rules](AGENTS.md#hard-rules). They are short, and they hold for people as much as for agents. The ones that matter most here: bytes from outside never crash the board, and stale or made-up battery values are never sent.
4. Add tests. A bug fix needs one that fails without the fix. A new parser or output needs a garbage test ([how](docs/development.md#layout)).
5. Update the docs your change makes wrong, in the same pull request.
6. Run `cargo xtask ci`. It is the same gate CI runs.
7. Write commits as described in [Commits](AGENTS.md#commits): a plain imperative subject, and a body that says why.

## Opening a pull request

**Open pull requests against `main`.** It is the only long-lived branch, and releases are tagged from it.

- **One topic per pull request.** Small ones get reviewed sooner. Leave unrelated refactoring and reformatting out.
- **Give it a title like a commit subject.** Pull requests are squashed into one commit on `main`.
- **Describe what changed and why**, and link the issue or backlog id. Add a screenshot when the setup app or a display looks different.
- **Say how you checked it:** which commands ran, and which board, BMS, computer or VESC you tried it on. "Not tested on hardware" is a perfectly good answer. Leaving it out is not.
- **Open a draft** if it isn't finished, you want early feedback, or you couldn't run the full gate yourself. Say what is missing.

CI has to be green before a merge. The maintainer reviews in their spare time, so an answer can take a while; a friendly reminder is fine. Push review changes as new commits, so it is easy to see what changed.

## Working with AI agents

Agentic work is welcome. It is held to the same standard as everything else, and **you are responsible for what you submit**, whichever tool typed it. This firmware reports on batteries, can switch their output off and feeds a motor controller, so code that merely looks right is not good enough.

Before you open the pull request:

- **Point the agent at [`AGENTS.md`](AGENTS.md).** It holds the project's rules, layout and commands, and leads to the rest of the docs. Claude Code loads it through `CLAUDE.md`; with other tools, check that they read it.
- **Read the whole diff yourself.** You should be able to explain every change and why it is there. If you can't, it isn't ready.
- **Run it, don't trust the summary.** See `cargo xtask ci` pass on the final state of the branch. For a visible change, open the app or the demo and look. An agent saying that it tested something is not a test.
- **Check that the tests test something.** Undo a bug fix and watch its test fail. Tests that repeat the code's own assumptions prove nothing, and a test, lint or check must never be weakened to get to green.
- **Check facts against a source.** Agents invent register addresses, scale factors and datasheet details convincingly. Protocol changes name where they come from: a capture, a datasheet or an existing implementation. Never present made-up frames as captures.
- **Be exact about hardware.** Only claim a test on a board, BMS or VESC if a person or an agent really ran it on one.
- **Cut what wasn't asked for:** drive-by rewrites, extra abstractions, comments that repeat the code, and new dependencies without a reason.
- **Remove the AI slop.** Clean every sign of unedited AI output out of code, comments, docs, interface text, commits and the pull request itself, with a skill made for it (a "humanizer" for text, a design review skill for the interface) or by hand. Typical tells are filler and marketing words, needless em dashes, emoji and bold text everywhere, summaries that repeat themselves, comments that narrate the code, leftover chat replies or placeholders, and stock gradients and card grids in the interface. Read the result again afterwards: a skill can miss things or change the meaning.

In the pull request:

- Keep the description short and true to the diff. Edit what the agent wrote.
- Answer review comments with your own understanding. An agent can help you, but don't just relay its replies.
- Leave out agent attribution, such as "Generated with" and `Co-Authored-By` lines for a tool. The commit check refuses them.

**Purely vibe coded pull requests that nobody has checked will be declined**, without a detailed review. The same goes for ones that arrive in bulk or are still full of AI slop. You are welcome back with a version you have verified and cleaned up.

**If you are an agent:** all of the above applies to you. The person you work for answers for the change, so make it easy for them to review: keep the diff small, target `main`, and tell them plainly, in the pull request too, what you did not verify.

## License

BabelBMS is under the [PolyForm Noncommercial License 1.0.0](LICENSE.md). By contributing you agree that your contribution is shared under the same license, and you confirm that you have the right to share it. Code taken from elsewhere needs a compatible license and a note saying where it comes from.
