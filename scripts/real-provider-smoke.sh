#!/usr/bin/env bash
# Smoke tests réels des providers installés (détection de dérive des protocoles ACP/Codex/Vibe/Antigravity).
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
