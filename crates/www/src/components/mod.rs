//! Shared marketing-site components and class strings.

pub mod benchmarks;
pub mod card;
pub mod feature_previews;
pub mod mascot;
pub mod stat;

pub const GITHUB_URL: &str = "https://github.com/kkir/stomatopod";
pub const DEPLOY_URL: &str = "https://github.com/kkir/stomatopod/blob/main/DEPLOY.md";
pub const README_URL: &str = "https://github.com/kkir/stomatopod#readme";
/// Methodology and full table in the open-source repo.
pub const BENCHMARKS_URL: &str = "https://github.com/kkir/stomatopod/blob/main/BENCHMARKS.md";

/// Primary call to action (teal gradient).
pub const CTA_PRIMARY: &str = "inline-flex items-center gap-1.5 px-[18px] py-2.5 rounded-[10px] text-[14px] font-semibold tracking-tight bg-grad-btn text-[#032621] shadow-glow no-underline hover:-translate-y-px transition-transform";
/// Secondary call to action (outlined).
pub const CTA_SECONDARY: &str = "inline-flex items-center gap-1.5 px-[18px] py-2.5 rounded-[10px] text-[14px] font-semibold tracking-tight border border-border-2 text-text-1 no-underline hover:border-border-3 hover:bg-surface-1 transition-colors";
/// Small eyebrow label above a heading.
pub const EYEBROW: &str = "text-teal-hi text-[12px] font-semibold uppercase tracking-[0.16em]";
/// Inline text link.
pub const TEXT_LINK: &str = "text-teal-hi hover:underline";
/// Inline code on a dark chip.
pub const CODE_CHIP: &str = "bg-black/40 rounded px-1 py-0.5 font-mono text-[12px]";
/// A multi-line code block.
pub const CODE_BLOCK: &str = "bg-black/40 rounded-lg p-3 sm:p-4 overflow-x-auto text-[12.5px] font-mono text-text-2 leading-relaxed";
