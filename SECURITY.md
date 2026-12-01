# Security policy

## Supported versions

Only the latest release receives fixes.

## Reporting a vulnerability

Please do **not** open a public issue for security problems. Use GitHub's
private reporting instead: on the repository page, open the **Security** tab
and choose **Report a vulnerability**.

Helpful details:

- the version (shown in the log file `%APPDATA%\EasyScreenShotMaker\app.log`)
- the steps to reproduce, and a sample file if the problem is triggered by
  opening an image or PSD file
- what you expected and what happened instead

You will get an answer as soon as possible, usually within a week.

## Scope

EasyScreenShotMaker runs locally and does not connect to the network. The
most relevant risks are crafted image or PSD files that crash the program or
exhaust its memory, and anything that could leak screenshot content (for
example the unobfuscated originals kept for the session in
`%LOCALAPPDATA%\EasyScreenShotMaker\session`).
