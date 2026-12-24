#!/bin/sh
# Prueba los hooks de .githooks en un repositorio temporal, sin tocar este.
# Uso, desde Git Bash en la raíz del proyecto: sh scripts/probar-hooks.sh
set -u

hooks=$(cd "$(dirname "$0")/../.githooks" && pwd)
tmp=$(mktemp -d)
trap 'cd / && rm -rf "$tmp"' EXIT

git init -q --bare "$tmp/remoto.git"
git init -q "$tmp/repo"
cd "$tmp/repo" || exit 1
git config user.name 'Persona de prueba'
git config user.email 'persona@example.com'
git config commit.gpgsign false
git config tag.gpgsign false
git config core.hooksPath "$hooks"
git remote add origin "$tmp/remoto.git"

fallas=0

aceptado() {
  descripcion=$1
  shift
  if salida=$("$@" 2>&1); then
    echo "ok      $descripcion"
  else
    echo "FALLA   $descripcion: se rechazó"
    printf '%s\n' "$salida"
    fallas=$((fallas + 1))
  fi
}

rechazado() {
  descripcion=$1
  shift
  if salida=$("$@" 2>&1); then
    echo "FALLA   $descripcion: se aceptó"
    fallas=$((fallas + 1))
  elif printf '%s' "$salida" | grep -q 'atribución automática'; then
    echo "ok      $descripcion"
  else
    echo "FALLA   $descripcion: falló por otra causa"
    printf '%s\n' "$salida"
    fallas=$((fallas + 1))
  fi
}

confirmar() {
  git commit -q --allow-empty -m 'fix: cambio de prueba' "$@"
}

echo 'commit-msg'
aceptado 'mensaje sin atribución' confirmar
aceptado 'mensaje que sólo nombra a Claude' git commit -q --allow-empty -m 'docs: explicar la atribución a Claude'
aceptado 'coautor real' confirmar -m 'Co-authored-by: Ana Pérez <ana@example.com>'
aceptado 'coautor real llamado Claude' confirmar -m 'Co-authored-by: Claude Dupont <claude@example.com>'
aceptado 'autor real con --author' confirmar --author='Ana Pérez <ana@example.com>'
rechazado 'trailer de Claude Code' confirmar -m 'Co-Authored-By: Claude <noreply@anthropic.com>'
rechazado 'trailer con el nombre del modelo' confirmar -m 'Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>'
rechazado 'trailer de Claude Code con otro correo' confirmar -m 'co-authored-by: claude code <bot@example.com>'
rechazado 'trailer de Anthropic' confirmar -m 'Co-authored-by: Anthropic <bot@example.com>'
rechazado 'trailer con la cuenta claude de GitHub' confirmar -m 'Co-authored-by: Claude <81847+claude@users.noreply.github.com>'
rechazado 'texto de Claude Code' confirmar -m 'Generated with [Claude Code](https://claude.com/claude-code)'
rechazado 'trailer Claude-Session' confirmar -m 'Claude-Session: https://claude.ai/code/session_prueba'
rechazado 'autor de Anthropic' confirmar --author='Claude <noreply@anthropic.com>'
rechazado 'committer de Anthropic' env GIT_COMMITTER_NAME=Claude GIT_COMMITTER_EMAIL=noreply@anthropic.com \
  git commit -q --allow-empty -m 'fix: cambio de prueba'

echo 'pre-push'
aceptado 'push sin atribución' git push -q origin HEAD:refs/heads/main
confirmar --no-verify -m 'Co-Authored-By: Claude <noreply@anthropic.com>'
rechazado 'push de un commit creado con --no-verify' git push -q origin HEAD:refs/heads/main
git tag -a v0.0.1 -m 'Versión de prueba'
rechazado 'push de un tag que apunta a ese commit' git push -q origin v0.0.1
git tag -d v0.0.1 >/dev/null
git reset -q --hard HEAD~1
aceptado 'push después de quitar ese commit' git push -q origin HEAD:refs/heads/main
aceptado 'push de una rama nueva' git push -q origin HEAD:refs/heads/otra
aceptado 'borrar una rama remota' git push -q origin :refs/heads/otra

echo
if [ "$fallas" -eq 0 ]; then
  echo 'Todas las pruebas pasaron.'
else
  echo "Fallaron $fallas pruebas."
  exit 1
fi
