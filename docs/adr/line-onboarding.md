# ADR: Platform-neutral LINE onboarding

- **Status:** Proposed
- **Date:** 2026-07-12
- **Tracking issue:** https://github.com/openabdev/openab/issues/1372

## 1. Problem

The built-in `openab setup` wizard is Discord-only. LINE users must manually
write configuration, arrange environment variables or Kubernetes Secrets,
register a public webhook URL, and verify it in the LINE Developers Console.
The AWS-specific `oabctl` provisioner is not an appropriate ownership boundary
for a setup flow that must also work locally, with Docker, and on Kubernetes.

## 2. User story

As an OpenAB operator, I want to run one setup wizard, choose LINE, enter the
LINE credentials once, and receive ready-to-use local/Docker or Kubernetes
artifacts without manually editing `config.toml`.

## 3. Requirements

1. `openab setup` supports Discord and LINE. `--platform discord|line` may skip
   the platform prompt for repeatable documentation and automation.
2. Existing Discord generation remains behavior-compatible.
3. The LINE flow securely prompts for `LINE_CHANNEL_SECRET` and
   `LINE_CHANNEL_ACCESS_TOKEN`.
4. The access token is validated with LINE's `GET /v2/bot/info` API before files
   are written.
5. The generated `config.toml` contains `[line]` trust configuration and never
   contains either LINE credential.
6. The wizard writes a separate credential artifact suitable for the selected
   deployment target:
   - Local/Docker: environment-file keys (`LINE_CHANNEL_SECRET`,
     `LINE_CHANNEL_ACCESS_TOKEN`).
   - Kubernetes: keys expected by the existing `openab-line` chart
     (`line-channel-secret`, `line-channel-access-token`) for
     `kubectl create secret --from-env-file`.
7. On Unix, credential artifacts are created with owner-only permissions.
8. The wizard prints exact next-step commands for Local, Docker, or
   Helm/Kubernetes; users do not have to edit generated files.
9. When an optional public HTTPS webhook URL is supplied, the wizard sets and
   tests it using LINE's webhook APIs. A failed communication test is reported
   clearly and does not discard generated artifacts.

## 4. Non-goals

- AWS ECS or `oabctl` integration.
- Creating a LINE Official Account or Messaging API channel.
- Provisioning a Kubernetes cluster, ingress controller, domain, or TLS.
- Storing credentials in a hosted OpenAB control plane.
- Quick Reply, Flex Message, or Postback-to-agent mappings.

## 5. Design

```text
openab setup [--platform line]
        |
        +--> platform credentials (hidden input)
        |       +--> validate LINE access token
        |
        +--> agent + deployment target
        |
        +--> config.toml (no LINE secrets)
        |
        +--> target-specific credential artifact (owner-only)
        |
        +--> exact Local / Docker / kubectl + Helm commands
        |
        `--> optional webhook URL
                +--> PUT /v2/bot/channel/webhook/endpoint
                `--> POST /v2/bot/channel/webhook/test
```

Platform and deployment target are typed enums shared by generation and tests.
LINE API operations live in the setup module, accept an injectable API base URL,
and use the existing blocking `reqwest` client because the wizard itself is
synchronous.

## 6. Security

- Prompts are hidden.
- `config.toml` and previews contain no LINE credentials.
- Secret artifact contents are never printed.
- Unix files use mode `0600` at creation time; documentation tells users to
  remove local credential files after importing them into their secret store.
- Kubernetes instructions use the chart's `existingSecret` path so credentials
  are not stored in Helm release values.
- The generated `[line]` section explicitly defaults to deny-all. Operators may
  enter initial allowed LINE user IDs or deliberately opt into allow-all.

## 7. Prior art

- **OpenClaw:** `openclaw onboard` combines channel selection and secret-aware
  configuration in a guided wizard while retaining manual configuration as an
  alternative.
- **Hermes Agent:** `hermes setup gateway` is a dedicated messaging setup slice
  within the main setup command and supports reconfiguration.

OpenAB follows their platform-aware setup pattern but emits deployment-neutral
artifacts instead of coupling onboarding to one cloud control plane.

## 8. Acceptance criteria

- [x] CLI parses `openab setup --platform discord|line` and rejects unknown
      platforms.
- [x] Discord config generation remains covered by existing tests.
- [x] LINE config contains `[line]`, explicit trust settings, and no credentials.
- [x] Local/Docker and Kubernetes credential formats have exact unit tests.
- [x] Credential non-leakage and Unix owner-only permissions are tested.
- [x] LINE bot-info validation handles success and non-2xx responses.
- [x] LINE webhook setup sends authenticated PUT and POST requests.
- [x] `success: false` webhook tests surface the LINE reason.
- [x] Next-step output uses `.env` for Local/Docker and `existingSecret` for Helm.
- [x] LINE-feature checks, focused tests, and strict `openab-core` Clippy pass.
- [ ] Repository-wide baseline checks pass in a native Unix environment.
- [x] `docs/line.md` documents the wizard path.

## 9. Alternatives considered

### `oabctl connect line`

Rejected for this feature because `oabctl` is an AWS ECS provisioner. It would
exclude local, Docker, and Kubernetes users and put platform onboarding inside a
cloud-specific boundary.

### Put credentials in `config.toml`

Rejected because the runtime already consumes LINE credentials from environment
variables and because configuration files are commonly committed or mounted as
ConfigMaps.

### Hosted web onboarding

Deferred because it introduces authentication, tenancy, secret custody, and a
new hosted subsystem. The CLI establishes the onboarding contract first.
