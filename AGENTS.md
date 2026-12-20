# Compilación de Sonidos

- Usá `npm run tauri -- build --bundles nsis -- --locked` para generar el instalador y `npm run tauri dev` para desarrollo. Estos comandos limpian los intermedios y conservan el instalador generado.
- Usá `npm run test:rust -- --offline` para las pruebas de Rust con las dependencias descargadas.
- Mantené la biblioteca, la papelera, los atajos y las preferencias del usuario al actualizar con el instalador.
