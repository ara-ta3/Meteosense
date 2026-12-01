mod atmosphere;
mod chart;
mod config;
mod http;
mod pressure;
mod slack;
mod weather;

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use chrono::{Timelike, Utc};
use clap::Parser;

use crate::config::{Config, SlackBot};

#[derive(Parser)]
#[command(about = "気圧と大気の状態を分析してSlackに通知します")]
struct Cli {
    #[arg(long, help = "Slackに投稿せず、分析結果を標準出力に表示する")]
    dry_run: bool,
    #[arg(
        long,
        value_name = "PNG",
        help = "指定したパスに気圧グラフのPNGを書き出す"
    )]
    chart: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("meteosense: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let config = Config::from_env()?;
    let slack = if cli.dry_run {
        None
    } else {
        Some(SlackBot::from_env()?)
    };

    let now = Utc::now();
    let reference = now
        .date_naive()
        .and_hms_opt(now.hour(), 0, 0)
        .context("現在時刻を毎時の基準時刻に変換できません")?
        .and_utc();
    let agent = http::agent();
    let hourly = weather::fetch(&agent, &config, reference)?;
    let analysis = pressure::analyze(&hourly, reference)?;
    let conditions = atmosphere::fetch_conditions(&agent, &config, reference)?;
    let air = match atmosphere::fetch_air(&agent, &config, reference) {
        Ok(air) => Some(air),
        Err(error) => {
            eprintln!(
                "meteosense: 大気質データを取得できませんでした: {error:#}。気圧と気象の通知は続行します"
            );
            None
        }
    };
    let health = atmosphere::summarize(&conditions, air.as_ref(), reference, config.timezone)?;
    let report = slack::Report::new(&analysis, health, &config.location_name, config.timezone);
    let chart_png = if slack.is_some() || cli.chart.is_some() {
        Some(chart::render_png(&hourly, reference, config.timezone)?)
    } else {
        None
    };
    if let Some(path) = cli.chart {
        chart::save_png(
            chart_png
                .as_deref()
                .context("気圧グラフの描画結果がありません")?,
            &path,
        )?;
    }

    match slack {
        Some(target) => slack::post(
            &agent,
            &target,
            &report,
            chart_png
                .as_deref()
                .context("Slackへ投稿する気圧グラフがありません")?,
        ),
        None => writeln!(io::stdout().lock(), "{}", report.text())
            .context("分析結果を標準出力に書き込めません"),
    }
}
