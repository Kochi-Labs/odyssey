# Reporting a vulnerability

[Send a private report to Kochi Labs](https://github.com/Kochi-Labs/odyssey/security/advisories/new). Use this channel for unexpected execution, access outside an intended destination, disclosure of private data or a suspected vulnerability. Keep details out of public issues. See [GitHub's reporting guide](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately) if you cannot open the form.

Include the Odyssey version, install method, distribution, desktop, expected behavior and the smallest safe reproduction with invented names. Omit personal files, real server URLs, credentials, logs containing paths and identifying screenshots. Do not repeat an operation that might destroy data.

If you suspect unintended writes, stop the affected operation. Preserve the original, the destination, any backups and recovery records. Avoid retrying, synchronizing or emptying Trash until the state has been reviewed. Report immediately, even if you cannot reproduce it.

## Scope

Odyssey is in preview development. There is no supported stable branch yet. The current preview and main branch are the focus for fixes. Keep your existing file manager and use disposable copies for tests. Treat action packs and custom commands as executable software.

Maintainers should triage privately, assess affected builds, pause distribution for credible critical reports, coordinate a fix and retest with synthetic files. Publish a minimal advisory and recovery instructions when safe. Never include the reporter's private paths or data.
