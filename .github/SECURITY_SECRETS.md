# Security Workflow Configuration Guide

This repository uses a single consolidated security workflow: [`.github/workflows/security.yml`](workflows/security.yml).

## GitHub Secrets Used

### Automatic
- `GITHUB_TOKEN` — provided automatically by GitHub Actions (least-privilege `permissions:` scoped per job).

### Optional
- `SEMGREP_APP_TOKEN` — optional enhanced Semgrep Cloud rules (`continue-on-error: true` when unset).
- `GITLEAKS_LICENSE` — optional GitLeaks Pro license (`continue-on-error: true` when unset).

## Included Scans (`security.yml`)

- **CodeQL Analysis** (TypeScript, with `.github/codeql/codeql-config.yml`)
- **Trivy Vulnerability Scanner** (filesystem SARIF uploaded to GitHub Security)
- **TruffleHog OSS** (verified secret detection)
- **GitLeaks** (optional license)
- **Semgrep** (optional token)
- **npm audit** & **ESLint**
- **Dependency Review** (on pull requests)
- **License Check** (`license-checker`)

All third-party actions are pinned to commit SHAs and maintained by `.github/dependabot.yml`.

## Local Validation

```bash
npm run validate:workflows
npm run security:audit
```
