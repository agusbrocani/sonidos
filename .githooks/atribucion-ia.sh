# Funciones que comparten los hooks commit-msg y pre-push.
#
# Detectan la atribución automática a Claude o Anthropic: el trailer
# Co-authored-by que agrega Claude Code, el texto "Generated with
# [Claude Code]", el trailer Claude-Session y las identidades de Anthropic
# o de la cuenta claude de GitHub. No rechazan un mensaje que sólo nombra
# a Claude ni a un coautor real que se llame Claude.

atribucion_trailer='^[[:space:]]*co-authored-by:[[:space:]]*((claude|anthropic)([-[:space:]]+(code|opus|sonnet|haiku|fable)[^<]*)?[[:space:]]*<|.*(@anthropic\.com|\+claude@users\.noreply\.github\.com|claude\[bot\]))'
atribucion_texto='^[[:space:]]*claude-session:|generated with \[claude code\]'
atribucion_identidad='@anthropic\.com>|\+claude@users\.noreply\.github\.com>|claude\[bot\]'

# Lee un commit con el formato de `git cat-file commit` y muestra las líneas
# con atribución automática. No muestra nada si el commit está limpio.
buscar_atribucion() {
  _contenido=$(cat)
  printf '%s\n' "$_contenido" | sed '/^$/q' | grep -E '^(author|committer) ' | grep -Ei -- "$atribucion_identidad"
  printf '%s\n' "$_contenido" | sed '1,/^$/d' | grep -Ei -e "$atribucion_trailer" -e "$atribucion_texto"
  return 0
}
