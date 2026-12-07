<p align="center">
  <img src="assets/app-icon/hicolor/256x256/apps/org.openw4.sigmawriter.png" width="128" height="128" alt="Icono de SigmaWriter">
</p>

# SigmaWriter

SigmaWriter es el procesador de textos de OpenW4 para Sigma Office. Está escrito en Rust sobre WordCraft y permite editar documentos DOCX, trabajar con estilos y tablas, revisar cambios y exportar a PDF.

## Descargas

Los instaladores y archivos portables se publican en [GitHub Releases](https://github.com/OpenW4/SigmaWriter/releases) cuando están disponibles.

| Plataforma | Distribución |
| --- | --- |
| Windows | Instalador MSI y ZIP portable |
| Linux | AppImage y archivo tar.gz |
| macOS | DMG, ZIP portable de la aplicación y ZIP de la CLI |

## Compilar desde el código fuente

```sh
git clone https://github.com/OpenW4/SigmaWriter.git
cd SigmaWriter
cargo run --locked --release -p wordcraft -- --sample
```

El manifiesto indica la versión mínima de Rust. Para compilar con traducciones y diccionarios, usa la revisión de `craft-i18n` indicada en `craft-i18n.rev` y configura `CRAFT_I18N_DIR` con su ruta absoluta. Los nombres de paquete de Cargo siguen la organización del proyecto original.

```sh
cargo run --locked --release -p wordcraft-cli -- convert entrada.docx salida.pdf
```

## Empaquetado y aceptación

El workflow [SigmaWriter packaging acceptance](.github/workflows/release.yml) genera y verifica los paquetes en Windows, Linux y macOS. Los archivos de aceptación quedan en el run de Actions. En macOS se usa firma ad hoc para esas pruebas.

SigmaWriter guarda sus preferencias y recursos de usuario en su perfil propio: `%APPDATA%\SigmaWriter` en Windows, `~/Library/Application Support/SigmaWriter` en macOS y `${XDG_CONFIG_HOME:-~/.config}/sigmawriter` en Linux. El canal estable consulta exclusivamente las publicaciones de `OpenW4/SigmaWriter`.

## Código y licencias

- [Arquitectura heredada](docs/architecture.md)
- [Compatibilidad con Microsoft Word](docs/target-app-parity.md)
- [Incidencias de SigmaWriter](https://github.com/OpenW4/SigmaWriter/issues)

SigmaWriter deriva de [WordCraft](https://github.com/storytold/wordcraft), creado por el equipo de ArtCraft y sus colaboradores. El código se distribuye bajo [MIT](LICENSE-MIT) o [Apache 2.0](LICENSE-APACHE). Consulta [NOTICE](NOTICE) y [ATTRIBUTION.md](ATTRIBUTION.md) para los créditos y licencias de recursos.
