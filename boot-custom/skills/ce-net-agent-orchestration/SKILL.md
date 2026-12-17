---
name: ce-net-agent-orchestration
description: Autonomous coding loops with ce-agent (Kindly / Foreman) and clean capability URI enforcement.
---

# ce-net Agent Orchestration Skill

- Launch background tasks: `ce-agent do "<task>" --cwd <dir>`
- Launch verified Build -> Verify -> Fix loops: `ce-agent loop "<goal>" --max-iters 4 --cwd <dir>`
- Inspect tasks: `ce-agent ls`, `ce-agent status <id>`, `ce-agent tail <id>`, `ce-agent wait <id>`
- All agent outputs are automatically sanitized to prevent broken raw-IP/raw-port links (`http://<ip>:<port>`, `ce://web/<ip>:<port>/`). Always deploy web artifacts via `ce-deploy <dir> --name <slug>` to **`https://<slug>.ce-net.com/`** (valid TLS, verified HTTP 200 via `curl -fsSL https://<slug>.ce-net.com/` + visual render check) AND **`ce://site/<slug>`**.
- Kindly is ALWAYS the AI/Foreman assistant helping users build and discover open-source projects; Leif is ALWAYS the human owner.
