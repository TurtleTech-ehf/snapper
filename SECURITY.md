# Security Policy

TurtleTech ehf takes security vulnerabilities seriously across all libraries, hosted services, and infrastructure repositories.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately via email to:

- **Primary:** `security@turtletech.us`
- **Fallback:** `info@turtletech.us`

Include as much of the following as you can:
- Affected repository, service URL, or version/tag (`vX.Y.Z` or commit SHA)
- Clear reproduction steps or minimal proof of concept
- Observed impact and any suggested mitigation

## Response Targets

- **Acknowledgment:** within **2 business days**
- **Initial triage & severity assessment:** within **5 business days**
- **Critical / High vulnerabilities:** patched, tagged (`security(...)`), and deployed as a top priority
- **Medium / Low vulnerabilities:** scheduled into the next maintenance release and documented in `CHANGELOG.md`

## Supported Versions

Security fixes are released on the latest `vX.Y.Z` tag on `main`. Please upgrade to the latest release before reporting issues already addressed in `CHANGELOG.md`.

## Safe Harbor

Good-faith security research that avoids degrading service availability, exfiltrating other users' data, or violating privacy will not face legal action from TurtleTech ehf.
