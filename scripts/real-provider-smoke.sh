#!/usr/bin/env bash
# Smoke tests réels des providers installés (détection de dérive des protocoles ACP/Codex/Vibe/Antigravity/Claude/DeepSeek/Grok/Kimi/Muse/Copilot/ZCode).
# Par défaut : handshakes + catalogues uniquement (aucun tour LLM).
# RUCHER_SMOKE_TURNS=1 : ajoute les tours simples réels (consomme des tokens).
set -euo pipefail

has_cmd() { command -v "$1" >/dev/null 2>&1; }
run_probe() {
  echo "+ cargo test -p rucher-providers --lib '$1' -- --ignored --exact --nocapture"
  cargo test -p rucher-providers --lib "$1" -- --ignored --exact --nocapture
}

opencode_available() {
  [ -n "${RUCHER_TEST_OPENCODE_COMMAND:-}" ] && return 0
  has_cmd opencode && return 0
  compgen -G "$HOME/.opencode/bin/opencode*" >/dev/null 2>&1
}

codex_available() {
  [ -n "${RUCHER_TEST_CODEX_COMMAND:-}" ] && return 0
  has_cmd codex && return 0
  [ -d "/Applications/ChatGPT.app" ] || [ -d "/Applications/Codex.app" ] && return 0
  if has_cmd powershell.exe; then
    powershell.exe -NoProfile -NonInteractive -Command \
      "if (Get-AppxPackage -Name 'OpenAI.Codex') { exit 0 } else { exit 1 }" >/dev/null 2>&1 && return 0
  fi
  return 1
}

vibe_available() {
  [ -n "${RUCHER_TEST_VIBE_ACP_COMMAND:-}" ] && return 0
  has_cmd vibe-acp && return 0
  compgen -G "$HOME/.local/bin/vibe-acp*" >/dev/null 2>&1 && return 0
  [ -n "${APPDATA:-}" ] && compgen -G "$APPDATA/uv/tools/mistral-vibe/*/vibe-acp*" >/dev/null 2>&1
}

antigravity_available() {
  [ -n "${RUCHER_TEST_ANTIGRAVITY_COMMAND:-}" ] && return 0
  has_cmd agy && return 0
  [ -x "${LOCALAPPDATA:-$HOME/AppData/Local}/agy/bin/agy.exe" ] && return 0
  [ -x "$HOME/.local/bin/agy" ] && return 0
  return 1
}

# 0 = authentifié (GEMINI_API_KEY ou agy login --status) ; échec = SKIP propre.
antigravity_authenticated() {
  [ -n "${GEMINI_API_KEY:-}" ] && return 0
  local bin="${RUCHER_TEST_ANTIGRAVITY_COMMAND:-}"
  if [ -z "$bin" ]; then
    if has_cmd agy; then
      bin="agy"
    elif [ -x "${LOCALAPPDATA:-$HOME/AppData/Local}/agy/bin/agy.exe" ]; then
      bin="${LOCALAPPDATA:-$HOME/AppData/Local}/agy/bin/agy.exe"
    elif [ -x "$HOME/.local/bin/agy" ]; then
      bin="$HOME/.local/bin/agy"
    else
      return 1
    fi
  fi
  AGY_CLI_DISABLE_AUTO_UPDATE=true "$bin" login --status >/dev/null 2>&1
}

if opencode_available; then
  run_probe acp::tests::probe_opencode_acp_catalog
  [ "${RUCHER_SMOKE_TURNS:-0}" = "1" ] && run_probe acp::tests::real_opencode_acp_simple_turn
else
  echo "SKIP OpenCode (binaire absent ; définir RUCHER_TEST_OPENCODE_COMMAND pour forcer)"
fi

if codex_available; then
  run_probe codex::tests::probe_codex_catalog
  [ "${RUCHER_SMOKE_TURNS:-0}" = "1" ] && run_probe codex::tests::real_codex_simple_turn
else
  echo "SKIP Codex (binaire absent ; définir RUCHER_TEST_CODEX_COMMAND pour forcer)"
fi

if vibe_available; then
  run_probe acp::tests::probe_vibe_acp_handshake
  run_probe acp::tests::probe_vibe_acp_catalog
  if [ "${RUCHER_SMOKE_TURNS:-0}" = "1" ]; then
    run_probe acp::tests::real_vibe_acp_simple_turn
  fi
else
  echo "SKIP Mistral Vibe (vibe-acp absent ; définir RUCHER_TEST_VIBE_ACP_COMMAND pour forcer)"
fi

claude_available() {
  [ -n "${RUCHER_TEST_CLAUDE_COMMAND:-}" ] && return 0
  has_cmd claude-agent-acp && return 0
  has_cmd claude-code-acp && return 0
  return 1
}

# 0 = authentifié (variable Claude ou `claude auth status`) ; échec = SKIP propre.
claude_authenticated() {
  [ -n "${ANTHROPIC_API_KEY:-}" ] && return 0
  [ -n "${ANTHROPIC_AUTH_TOKEN:-}" ] && return 0
  [ -n "${CLAUDE_CODE_OAUTH_TOKEN:-}" ] && return 0
  has_cmd claude || return 1
  claude auth status >/dev/null 2>&1
}

if antigravity_available; then
  if antigravity_authenticated; then
    run_probe acp::tests::probe_antigravity_handshake
    run_probe acp::tests::probe_antigravity_catalog
    if [ "${RUCHER_SMOKE_TURNS:-0}" = "1" ]; then
      run_probe acp::tests::real_antigravity_simple_turn
      run_probe acp::tests::probe_antigravity_resume
    fi
  else
    echo "SKIP Antigravity (agy installé mais non authentifié ou version sans --status : exécuter \`agy login\` ou définir GEMINI_API_KEY)"
  fi
else
  echo "SKIP Antigravity (agy absent ; définir RUCHER_TEST_ANTIGRAVITY_COMMAND pour forcer)"
fi

if claude_available; then
  if claude_authenticated; then
    run_probe acp::tests::probe_claude_handshake
  else
    echo "SKIP Claude CLI (adaptateur installé mais non authentifié : exécuter \`claude auth login\` ou définir ANTHROPIC_API_KEY)"
  fi
else
  echo "SKIP Claude CLI (claude-agent-acp absent ; définir RUCHER_TEST_CLAUDE_COMMAND pour forcer)"
fi

deepseek_available() {
  [ -n "${RUCHER_TEST_DEEPSEEK_COMMAND:-}" ] && return 0
  has_cmd dsh && return 0
  return 1
}

# 0 = authentifié (DEEPSEEK_API_KEY ou .credentials.yaml non vide) ; échec = SKIP propre.
deepseek_authenticated() {
  [ -n "${DEEPSEEK_API_KEY:-}" ] && return 0
  local dsh_home="${DSH_HOME:-$HOME/.dsh}"
  [ -s "$dsh_home/.credentials.yaml" ]
}

if deepseek_available; then
  if deepseek_authenticated; then
    run_probe acp::tests::probe_deepseek_handshake
  else
    echo "SKIP DeepSeek Harness (dsh installé mais non authentifié : définir DEEPSEEK_API_KEY, renseigner ~/.dsh/.env, ou configurer un fournisseur via \`dsh web\` Settings → Models)"
  fi
else
  echo "SKIP DeepSeek Harness (dsh absent ; définir RUCHER_TEST_DEEPSEEK_COMMAND pour forcer)"
fi

grok_available() {
  [ -n "${RUCHER_TEST_GROK_COMMAND:-}" ] && return 0
  has_cmd grok && return 0
  compgen -G "${GROK_HOME:-$HOME/.grok}/bin/grok*" >/dev/null 2>&1 && return 0
  compgen -G "$HOME/.grok/bin/grok*" >/dev/null 2>&1
}

# 0 = authentifié (XAI_API_KEY ou auth.json en cache non vide) ; échec = SKIP propre.
grok_authenticated() {
  [ -n "${XAI_API_KEY:-}" ] && return 0
  [ -s "${GROK_HOME:-$HOME/.grok}/auth.json" ]
}

if grok_available; then
  if grok_authenticated; then
    run_probe acp::tests::probe_grok_handshake
  else
    echo "SKIP Grok Build (grok installé mais non authentifié : exécuter \`grok login\` ou \`grok login --device-auth\` en SSH/headless, ou définir XAI_API_KEY)"
  fi
else
  echo "SKIP Grok Build (grok absent ; définir RUCHER_TEST_GROK_COMMAND pour forcer)"
fi

kimi_available() {
  [ -n "${RUCHER_TEST_KIMI_COMMAND:-}" ] && return 0
  has_cmd kimi && return 0
  [ -n "${KIMI_INSTALL_DIR:-}" ] && compgen -G "$KIMI_INSTALL_DIR/bin/kimi*" >/dev/null 2>&1 && return 0
  compgen -G "$HOME/.kimi-code/bin/kimi*" >/dev/null 2>&1 && return 0
  compgen -G "$HOME/.local/bin/kimi*" >/dev/null 2>&1
}

# 0 = authentifié (paire KIMI_MODEL_NAME/API_KEY, credentials OAuth, ou provider config.toml) ;
# échec = SKIP propre. KIMI_API_KEY seul ne suffit pas.
kimi_authenticated() {
  [ -n "${KIMI_MODEL_NAME:-}" ] && [ -n "${KIMI_MODEL_API_KEY:-}" ] && return 0
  local kimi_home="${KIMI_CODE_HOME:-$HOME/.kimi-code}"
  compgen -G "$kimi_home/credentials/*.json" >/dev/null 2>&1 && return 0
  command -v python3 >/dev/null 2>&1 || command -v python >/dev/null 2>&1 || return 1
  local py
  py="$(command -v python3 || command -v python)"
  "$py" -c 'import sys,tomllib; d=tomllib.load(open(sys.argv[1],"rb")); ps=d.get("providers",{}); sys.exit(0 if any(str(p.get("api_key","")).strip() or str(p.get("api_key_env","")).strip() for p in ps.values() if isinstance(p,dict)) else 1)' "$kimi_home/config.toml" >/dev/null 2>&1
}

if kimi_available; then
  if kimi_authenticated; then
    run_probe acp::tests::probe_kimi_handshake
  else
    echo "SKIP Kimi Code (kimi installé mais non authentifié : exécuter \`kimi login\` dans un terminal, configurer un provider dans \$KIMI_CODE_HOME/config.toml, ou définir KIMI_MODEL_NAME + KIMI_MODEL_API_KEY)"
  fi
else
  echo "SKIP Kimi Code (kimi absent ; définir RUCHER_TEST_KIMI_COMMAND pour forcer)"
fi

muse_available() {
  [ -n "${RUCHER_TEST_MUSE_COMMAND:-}" ] && return 0
  has_cmd muse && return 0
  [ -n "${MUSE_INSTALL_DIR:-}" ] && { [ -x "$MUSE_INSTALL_DIR/muse" ] || [ -x "$MUSE_INSTALL_DIR/bin/muse" ]; } && return 0
  [ -x "$HOME/.local/bin/muse" ] && return 0
  [ -n "${LOCALAPPDATA:-}" ] && [ -x "$LOCALAPPDATA/Programs/muse/muse.exe" ] && return 0
  return 1
}

# 0 = authentifié (META_API_KEY ou providers non vide dans auth.json) ; échec = SKIP propre.
muse_authenticated() {
  [ -n "${META_API_KEY:-}" ] && return 0
  local auth="${MUSE_AUTH_PATH:-}"
  if [ -z "$auth" ] && [ -n "${XDG_CONFIG_HOME:-}" ]; then
    auth="$XDG_CONFIG_HOME/muse/auth.json"
  fi
  if [ -z "$auth" ]; then
    auth="$HOME/.config/muse/auth.json"
  fi
  [ -f "$auth" ] || return 1
  command -v python3 >/dev/null 2>&1 || command -v python >/dev/null 2>&1 || return 1
  local py
  py="$(command -v python3 || command -v python)"
  "$py" -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if isinstance(d.get("providers"),dict) and d["providers"] else 1)' "$auth" >/dev/null 2>&1
}

if muse_available; then
  if muse_authenticated; then
    run_probe acp::tests::probe_muse_handshake
  else
    echo "SKIP Muse Code (muse installé mais non authentifié : exécuter \`muse login\` dans un terminal, \`muse auth set\`, ou définir META_API_KEY)"
  fi
else
  echo "SKIP Muse Code (muse absent ; définir RUCHER_TEST_MUSE_COMMAND pour forcer)"
fi

copilot_available() {
  [ -n "${RUCHER_TEST_COPILOT_COMMAND:-}" ] && return 0
  has_cmd copilot && return 0
  [ -x "$HOME/.local/bin/copilot" ]
}

# 0 = authentifié (variable jeton ou login dans config.json) ; échec = SKIP propre.
copilot_authenticated() {
  [ -n "${COPILOT_GITHUB_TOKEN:-}" ] && return 0
  [ -n "${GH_TOKEN:-}" ] && return 0
  [ -n "${GITHUB_TOKEN:-}" ] && return 0
  local cfg="${COPILOT_HOME:-$HOME/.copilot}/config.json"
  [ -f "$cfg" ] || return 1
  command -v python3 >/dev/null 2>&1 || command -v python >/dev/null 2>&1 || return 1
  local py
  py="$(command -v python3 || command -v python)"
  "$py" -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if (isinstance(d.get("loggedInUsers"),list) and d["loggedInUsers"]) or (isinstance(d.get("copilot_tokens"),dict) and d["copilot_tokens"]) else 1)' "$cfg" >/dev/null 2>&1
}

if copilot_available; then
  if copilot_authenticated; then
    run_probe acp::tests::probe_copilot_handshake
  else
    echo "SKIP GitHub Copilot (copilot installé mais non authentifié : exécuter \`copilot login\`, définir COPILOT_GITHUB_TOKEN/GH_TOKEN/GITHUB_TOKEN, ou lancer \`gh auth login\`)"
  fi
else
  echo "SKIP GitHub Copilot (copilot absent ; définir RUCHER_TEST_COPILOT_COMMAND pour forcer)"
fi

zcode_available() {
  [ -n "${RUCHER_TEST_ZCODE_COMMAND:-}" ] && return 0
  has_cmd zcode-acp-server && return 0
  [ -n "${APPDATA:-}" ] && [ -f "$APPDATA/npm/zcode-acp-server.cmd" ] && return 0
  [ -x "$HOME/.local/bin/zcode-acp-server" ]
}

# 0 = authentifié (credentials ZCode ou compte pont non vides dans $ZCODE_HOME/v2) ;
# échec = SKIP propre. Contenu jamais lu, taille seule testée.
zcode_authenticated() {
  local zhome="${ZCODE_HOME:-$HOME/.zcode}/v2"
  [ -s "$zhome/config.json" ] && return 0
  [ -s "$zhome/provider_config.json" ] && return 0
  [ -s "$zhome/credentials.json" ] && return 0
  [ -s "$zhome/acp-accounts.json" ]
}

if zcode_available; then
  if zcode_authenticated; then
    run_probe acp::tests::probe_zcode_handshake
  else
    echo "SKIP Z.ai ZCode (pont installé mais non authentifié : se connecter dans ZCode Desktop, configurer une clé dans ~/.zcode, ou exécuter \`zcode-acp setup --provider zai\`)"
  fi
else
  echo "SKIP Z.ai ZCode (zcode-acp-server absent ; définir RUCHER_TEST_ZCODE_COMMAND pour forcer)"
fi
