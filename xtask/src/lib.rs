use anyhow::Result;
use std::ffi::OsString;

mod cli;
mod cli_bundle;
mod client;
mod flutter;
mod generated_file;
mod host_mcp;
mod module_tree;
mod release;
mod release_bundle;
mod remote_helper;
mod runtime_source_baseline;
mod rust_bridge;
mod studio_acceptance;
mod studio_tool;
mod studio_version;
mod test_project;
mod toolchain;

pub fn run(args: impl IntoIterator<Item = OsString>) -> Result<()> {
    match cli::parse(args)? {
        cli::ParseOutcome::Display(output) => {
            print!("{output}");
            Ok(())
        }
        cli::ParseOutcome::Run(command) => {
            if toolchain::required_for(&command) {
                toolchain::sync()?;
            }
            match command {
                cli::Command::Flutter(options) => {
                    studio_tool::run(studio_tool::StudioTool::Flutter, options.args)
                }
                cli::Command::Dart(options) => {
                    studio_tool::run(studio_tool::StudioTool::Dart, options.args)
                }
                cli::Command::PreviewGui(options) => flutter::preview_gui(&options.args),
                cli::Command::GenerateGui => flutter::generate_gui(),
                cli::Command::CheckGuiGenerated => flutter::check_gui_generated(),
                cli::Command::VerifyGui => flutter::verify_gui(),
                cli::Command::VerifyClient => client::verify(),
                cli::Command::ScanObservations => flutter::scan_observations(),
                cli::Command::RuntimeSourceBaseline { rev, worktree } => {
                    runtime_source_baseline::run(rev.as_deref(), worktree)
                }
                cli::Command::TestProject(options) => test_project::run(options),
                cli::Command::ManualGui(options) => studio_acceptance::run(&options.args),
                cli::Command::RunGui(options) => flutter::run_gui(options),
                cli::Command::BuildGui(options) => flutter::build_gui(options),
                cli::Command::BuildAnywk { output } => cli_bundle::build_release(&output),
                cli::Command::AssembleGui {
                    bundle,
                    anywk,
                    source_sha,
                } => cli_bundle::assemble_gui(&bundle, &anywk, &source_sha),
                cli::Command::ReleaseGui { action } => release::run(action),
                cli::Command::BuildRemoteHelper(options) => remote_helper::build(options),
            }
        }
    }
}
