#[cfg(unix)]
mod closed_stdout;
mod convert_fields;
mod convert_font_notices;
mod convert_password;
mod convert_region;
mod custom_dictionary;
mod folder_options;
mod help;
mod inspect_language;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod malloc_tuning;
mod man_and_completions;
mod mcp_refused_paths;
mod mcp_roots;
#[cfg(all(unix, not(target_os = "macos")))]
mod non_utf8_args;
mod password_env;
mod picture_then_typing;
mod reproducible_pdf;
mod strict;
mod styles;
mod text_stories;
mod text_tracked;
mod wrote_on_stdout;
