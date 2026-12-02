# Security policy

## Reporting a vulnerability

Please do not open a public issue for a security problem.

Report it privately through GitHub: on the repository page, open
**Security → Report a vulnerability** (a private security advisory). Include
what you found, how to reproduce it, and which version or commit you tested.

You should get a first answer within a week. Once a fix is ready we will
publish a release and credit you in the advisory, unless you prefer
otherwise.

## Supported versions

Memex is at V0: only the latest release receives security fixes.

## Scope

In scope: anything that lets someone read or change notes, accounts or
settings they should not have access to; ways for an AI client to exceed the
folders it was granted; problems in the installer or the self-update that
compromise the server.

The intended guarantees and the known limits (no encryption at rest,
instance administrators can read every brain, no two-factor authentication
yet) are described in [docs/security.md](docs/security.md). Those limits are
not vulnerabilities, but suggestions to improve them are welcome as regular
issues.
