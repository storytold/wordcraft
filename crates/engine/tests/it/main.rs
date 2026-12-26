::core::cfg_select! { craft_wingman => { ::craft_ai_agents::wingman::host!(); } _ => {
mod comment_anchors;
mod comment_ids;
mod content_controls;
mod date_fields;
mod drop_cap;
mod find_validation;
mod macro_packages;
mod odt_charts;
mod odt_fields;
mod odt_forms;
mod odt_objects;
mod odt_password;
#[cfg(not(target_arch = "wasm32"))]
mod odt_sections;
mod odt_toc;
mod recovery_format;
#[cfg(not(target_arch = "wasm32"))]
mod rtf_sections;
#[cfg(not(target_arch = "wasm32"))]
mod safe_save;
mod three_column_headers;

mod ref_paragraph_numbers;
}} // wingman:host
