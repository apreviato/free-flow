# Security

FreeFlow can see your screen and, in `--live` mode, control your mouse and keyboard. Treat it like any tool with those powers.

## Reporting a vulnerability

Please report privately to the maintainers (open a private security advisory on the repository once it is public). Do not open a public issue for vulnerabilities. We aim to reply within 7 days.

## What the project guarantees

- **Local by default.** The default model, safety check and speech to text run on this computer. `freeflow doctor` and `freeflow serve` say when something does not. `local_only` refuses every service that is elsewhere.
- **Nothing acts without a yes.** The command line and the Windows and Linux clients only show a plan unless you pass `--live` and confirm. In the Windows and Linux app choosing *Do it* (or *Always do the task* in its settings) is that yes. The macOS app says on one screen what it shares, and with whom, before the first frame, and acts in Background mode by default.
- **A brain is not a way in.** A program that connects to a brain you started gets no live mode unless you started it with `--allow-live`.
- **Kill switch.** Esc twice within 1 s stops the run and releases held keys. Real mouse or keyboard input pauses the agent. `--live` refuses to start if it cannot listen for this.
- **Confirmation for irreversible actions.** Sending a message or email, deleting, purchases and payments, and entering credentials ask first in the terminal, the clients and the macOS app (the user can turn confirmations off). The Windows and Linux app does **not** ask after *Do it*, unless you turn on *Ask before it sends, deletes, pays or closes something* in its settings: use that with a model you do not trust to read your wishes. The fixed rules, such as the ones against wiping a disk, refuse in every case.
- **Passwords stay out.** Password and secure text field values are never read or sent. On macOS the app also blacks out password fields in every frame before it is encoded. The focused password field is always covered, wherever it is: on the whole screen the focused application's focus is checked (so a prompt in another app's panel counts), in Private mode the shared app's. When the app cannot tell whether the focused element is a password field, cannot read its bounds, or does not have Accessibility access, it sends no frame. Other password fields of the front app (or the shared app) are hidden on a best-effort basis, from a scan refreshed at most every half second. Chrome and other Chromium browsers are asked to expose their page content to Accessibility. When a browser reports the page as the focused element, the app asks the page for its focused element and then for the element at the caret. No frame is sent when the page shows no content to Accessibility, when a read fails, or when neither answers and a check of that page has not yet found it free of password fields. While a session runs, these browsers build accessibility trees, which costs them some CPU and memory. This browser path has not yet been checked on a real Mac, so for now treat password fields in Chrome and other Chromium browsers as best effort. While frames are held for more than about 2 s, the app says why and the agent pauses instead of acting on an old screenshot; if the hold lasts, the run stops and names the cause. Fields an app does not report to Accessibility, custom controls, and the Python-only capture of `freeflow run` are not covered.
- **No telemetry.** No analytics, update check or crash report. With a ChatGPT sign-in, FreeFlow asks npm's public registry for the number of the newest Codex release, which OpenAI's model list needs; nothing about you is in that request. A run log (`runs/*.jsonl`) is written only with `--runs-dir` or `log_sessions = true`.
- **Keys stay with you.** Keys are read from environment variables at call time, and config files only name the variable. A key you paste in the app, and a ChatGPT sign-in, are kept in `~/.config/freeflow/secrets.json`: encrypted for your Windows account, or a file only you can read elsewhere. They go only to the service they belong to. Logs record variable names, never values. Provider error messages are reduced to the error text.
- **Pinned dependencies.** Exact versions in `pyproject.toml`.

## What you should know

- The model is told the system's version and language, the date and, on Windows with the full screen shared, the names of the installed apps and of the buttons, fields and links in the window in front (never the content of a password field). With a cloud model these go to that provider too.
- With a cloud model, screenshots are sent to that provider, and to the decision provider for risk checks if you chose a cloud one.
- While you type or say a task in the app, a model on this computer already reads a picture of the screen, so that it can start at once. A cloud model gets nothing before the task starts.
- A spoken task starts before the end of the sentence, with the words that are certain. In *Do it* mode that means real clicks while you speak. Words the speech model is not sure of are not acted on.
- On Linux the model sees its own drawings, and the app's window, in the screenshots. On Windows both are left out.
- `runs/*.jsonl` contains the prompts, typed text and model output. Keep it private.
- Password fields are blacked out in screenshots on macOS only. On Windows and Linux a password that is visible on the screen is in the picture.
- Exclude apps from capture on macOS with `--exclude-app <bundle id>`, for example a password manager. On Windows and Linux, `--private APP` shares one app only.
- Grant Screen Recording, Accessibility and Input Monitoring only to the terminal you run it from.
