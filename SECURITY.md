# Security policy

## Reporting a vulnerability

Report vulnerabilities privately: on GitHub, open this repository's **Security** tab and choose **Report a vulnerability**. Do not open a public issue for a security problem.

Include the Paperline commit or version, what an attacker can achieve, and the smallest reproduction you have. Never attach real documents, tokens, keys, server addresses or screenshots of a real library; describe them or use synthetic data.

The maintainer aims to acknowledge a report within 7 days and to agree a disclosure date with you once a fix exists.

## Scope

Paperline handles device tokens, AI provider keys and SSH credentials (kept only in the freedesktop Secret Service), documents synced from a tablet, and responses from sync servers, AI providers and the tablet. Problems in any of these, and in the build and release pipeline, are in scope.

## Supported versions

Paperline has no release yet; only `main` is supported. From 1.0.0 the latest release is supported.
