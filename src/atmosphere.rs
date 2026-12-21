use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, NaiveDate, TimeDelta, Timelike, Utc};
use chrono_tz::Tz;
use serde::Deserialize;
use ureq::Agent;

use crate::config::Config;
use crate::pressure::HORIZON_HOURS;
use crate::weather::fetch_json;

const FORECAST_URL: &str = "https://api.open-meteo.com/v1/forecast";
const AIR_URL: &str = "https://air-quality-api.open-meteo.com/v1/air-quality";
const SERVICE: &str = "Open-Meteo";
const AIR_SERVICE: &str = "Open-Meteo Air Quality";
const HOURLY_VARS: &str = "temperature_2m,relative_humidity_2m,dew_point_2m,apparent_temperature,wet_bulb_temperature_2m,precipitation,precipitation_probability,weather_code,wind_speed_10m,wind_gusts_10m,uv_index,visibility,cloud_cover,vapour_pressure_deficit,cape,freezing_level_height";
const DAILY_VARS: &str = "temperature_2m_max,temperature_2m_min,sunrise,sunset,daylight_duration";
const AIR_VARS: &str = "pm2_5,pm10,ozone,nitrogen_dioxide,sulphur_dioxide,carbon_monoxide,dust,us_aqi,european_aqi,aerosol_optical_depth,grass_pollen,mugwort_pollen,ragweed_pollen,birch_pollen,alder_pollen,olive_pollen";
const HORIZON: i64 = HORIZON_HOURS as i64;
const NOTE: &str = "区分はモデル値からの暫定目安であり、診断や症状の予測ではない。暑さ指数（WBGT）の公式値ではなく、花粉はCAMS欧州モデル（スギ・ヒノキは含まない）。";

type Samples = BTreeMap<DateTime<Utc>, f64>;
type Codes = BTreeMap<DateTime<Utc>, i32>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Cue {
    Normal,
    Slight,
    Caution,
    Warning,
}

impl Cue {
    fn label(self) -> &'static str {
        match self {
            Self::Normal => "通常",
            Self::Slight => "やや注意",
            Self::Caution => "注意",
            Self::Warning => "警戒",
        }
    }
}

struct Flag {
    cue: Cue,
    topic: &'static str,
}

pub(crate) struct HealthSummary {
    pub headline: String,
    pub body: String,
}

#[derive(Clone)]
pub(crate) struct Conditions {
    elevation_m: f64,
    temperature_c: Samples,
    humidity_pct: Samples,
    dew_point_c: Samples,
    apparent_c: Samples,
    wet_bulb_c: Samples,
    precipitation_mm: Samples,
    precipitation_probability_pct: Samples,
    weather_code: Codes,
    wind_kmh: Samples,
    gust_kmh: Samples,
    uv: Samples,
    visibility_m: Samples,
    cloud_pct: Samples,
    vpd_kpa: Samples,
    cape_j_kg: Samples,
    freezing_level_m: Samples,
    days: BTreeMap<NaiveDate, CalendarDay>,
}

#[derive(Clone)]
struct CalendarDay {
    temp_max_c: f64,
    temp_min_c: f64,
    sunrise: Option<DateTime<Utc>>,
    sunset: Option<DateTime<Utc>>,
    daylight_seconds: f64,
}

#[derive(Clone)]
pub(crate) struct AirQuality {
    us_aqi: Samples,
    european_aqi: Samples,
    pm2_5: Samples,
    pm10: Samples,
    ozone: Samples,
    nitrogen_dioxide: Samples,
    sulphur_dioxide: Samples,
    carbon_monoxide: Samples,
    dust: Samples,
    aerosol_optical_depth: Samples,
    pollen: Vec<Pollen>,
}

#[derive(Clone)]
struct Pollen {
    name: &'static str,
    grains: Samples,
}

pub(crate) fn fetch_conditions(
    agent: &Agent,
    config: &Config,
    reference: DateTime<Utc>,
) -> Result<Conditions> {
    let latitude = config.latitude.to_string();
    let longitude = config.longitude.to_string();
    let (start, end) = gmt_window(reference);
    let hourly: HourlyWeatherResponse = fetch_json(
        agent,
        SERVICE,
        FORECAST_URL,
        &[
            ("latitude", latitude.as_str()),
            ("longitude", longitude.as_str()),
            ("cell_selection", "nearest"),
            ("hourly", HOURLY_VARS),
            ("timezone", "GMT"),
            ("timeformat", "unixtime"),
            ("start_hour", start.as_str()),
            ("end_hour", end.as_str()),
        ],
    )?;
    let timezone = config.timezone.to_string();
    let daily: DailyWeatherResponse = fetch_json(
        agent,
        SERVICE,
        FORECAST_URL,
        &[
            ("latitude", latitude.as_str()),
            ("longitude", longitude.as_str()),
            ("cell_selection", "nearest"),
            ("daily", DAILY_VARS),
            ("timezone", timezone.as_str()),
            ("timeformat", "unixtime"),
            ("past_days", "1"),
            ("forecast_days", "2"),
        ],
    )?;
    let hourly = hourly.into_part()?;
    Ok(Conditions {
        elevation_m: hourly.elevation_m,
        temperature_c: hourly.temperature_c,
        humidity_pct: hourly.humidity_pct,
        dew_point_c: hourly.dew_point_c,
        apparent_c: hourly.apparent_c,
        wet_bulb_c: hourly.wet_bulb_c,
        precipitation_mm: hourly.precipitation_mm,
        precipitation_probability_pct: hourly.precipitation_probability_pct,
        weather_code: hourly.weather_code,
        wind_kmh: hourly.wind_kmh,
        gust_kmh: hourly.gust_kmh,
        uv: hourly.uv,
        visibility_m: hourly.visibility_m,
        cloud_pct: hourly.cloud_pct,
        vpd_kpa: hourly.vpd_kpa,
        cape_j_kg: hourly.cape_j_kg,
        freezing_level_m: hourly.freezing_level_m,
        days: daily.into_days(config.timezone)?,
    })
}

pub(crate) fn fetch_air(
    agent: &Agent,
    config: &Config,
    reference: DateTime<Utc>,
) -> Result<AirQuality> {
    let latitude = config.latitude.to_string();
    let longitude = config.longitude.to_string();
    let (start, end) = gmt_window(reference);
    let response: AirResponse = fetch_json(
        agent,
        AIR_SERVICE,
        AIR_URL,
        &[
            ("latitude", latitude.as_str()),
            ("longitude", longitude.as_str()),
            ("cell_selection", "nearest"),
            ("hourly", AIR_VARS),
            ("timezone", "GMT"),
            ("timeformat", "unixtime"),
            ("start_hour", start.as_str()),
            ("end_hour", end.as_str()),
        ],
    )?;
    response.into_air()
}

pub(crate) fn summarize(
    conditions: &Conditions,
    air: Option<&AirQuality>,
    reference: DateTime<Utc>,
    timezone: Tz,
) -> Result<HealthSummary> {
    let mut flags = Vec::new();
    let mut lines = Vec::new();

    let (line, line_flags) = feels_line(conditions, reference, timezone)?;
    flags.extend(line_flags);
    lines.push(line);

    let (line, line_flags) = change_line(conditions, reference, timezone)?;
    flags.extend(line_flags);
    lines.push(line);

    let (line, line_flags) = moisture_line(conditions, reference)?;
    flags.extend(line_flags);
    lines.push(line);

    let (line, line_flags) = uv_line(conditions, reference)?;
    flags.extend(line_flags);
    lines.push(line);

    let (line, line_flags) = air_line(air, reference, timezone);
    flags.extend(line_flags);
    lines.push(line);

    let (line, line_flags) = pollen_line(air, reference);
    flags.extend(line_flags);
    lines.push(line);

    let (line, line_flags) = outlook_line(conditions, reference)?;
    flags.extend(line_flags);
    lines.push(line);

    lines.push(daylight_line(conditions, reference, timezone)?);
    lines.push(outdoor_line(conditions, air, reference, timezone)?);
    lines.push(NOTE.to_owned());

    Ok(HealthSummary {
        headline: headline(&flags),
        body: lines.join("\n"),
    })
}

fn feels_line(
    conditions: &Conditions,
    reference: DateTime<Utc>,
    timezone: Tz,
) -> Result<(String, Vec<Flag>)> {
    let temperature = round1(value_at(&conditions.temperature_c, reference, "気温")?);
    let apparent = round1(value_at(&conditions.apparent_c, reference, "体感温度")?);
    let wet_bulb = round1(value_at(&conditions.wet_bulb_c, reference, "湿球温度")?);
    let humidity = value_at(&conditions.humidity_pct, reference, "湿度")?;
    let apparent_window = read_all(&conditions.apparent_c, reference, 0, HORIZON, "体感温度")?;
    let wet_window = read_all(&conditions.wet_bulb_c, reference, 0, HORIZON, "湿球温度")?;
    let (apparent_min, apparent_max) =
        bounds(apparent_window.iter().map(|(_, value)| round1(*value)));
    let wet_max = wet_window
        .iter()
        .map(|(_, value)| round1(*value))
        .fold(f64::NEG_INFINITY, f64::max);
    let night_min = apparent_window
        .iter()
        .filter(|(time, _)| *time > reference && is_night(*time, timezone))
        .map(|(_, value)| round1(*value))
        .reduce(f64::min)
        .context("夜の体感温度がありません")?;
    let discomfort = round0(discomfort_index(temperature, humidity));
    let feel_note = if temperature - apparent >= 3.0 {
        "風で体感が下がっている。"
    } else if apparent - temperature >= 2.0 {
        "日射や湿度で体感が上がっている。"
    } else {
        ""
    };
    let flags = flags_above(&[
        (
            heat_apparent(apparent_max).max(heat_wet_bulb(wet_max)),
            "暑さ",
        ),
        (cold_cue(apparent_min), "寒さ"),
    ]);
    let line = format!(
        "体感 {apparent:.1}°C（気温 {temperature:.1}°C、湿球 {wet_bulb:.1}°C、不快指数 {discomfort:.0}）。{feel_note}今後24時間の体感 {apparent_min:.1}〜{apparent_max:.1}°C。夜（21時から7時前）の最低体感 {night_min:.1}°C。{}",
        cue_phrase(&flags)
    );
    Ok((line, flags))
}

fn change_line(
    conditions: &Conditions,
    reference: DateTime<Utc>,
    timezone: Tz,
) -> Result<(String, Vec<Flag>)> {
    let current = round1(value_at(&conditions.temperature_c, reference, "気温")?);
    let past = round1(value_at(
        &conditions.temperature_c,
        reference - TimeDelta::hours(HORIZON),
        "気温",
    )?);
    let future = read_all(&conditions.temperature_c, reference, 1, HORIZON, "気温")?;
    let (future_min, future_max) = bounds(future.iter().map(|(_, value)| round1(*value)));
    let past_delta = round1(current - past);
    let min_delta = round1(future_min - current);
    let max_delta = round1(future_max - current);
    let today = calendar_day(conditions, reference, timezone)?;
    let range = round1(today.temp_max_c - today.temp_min_c);
    let flags = flags_above(&[(
        drop_cue(past_delta)
            .max(drop_cue(min_delta))
            .max(diurnal_cue(range)),
        "気温変化",
    )]);
    let line = format!(
        "気温変化 過去24時間 {past_delta:+.1}°C。今後24時間の最低は現在より {min_delta:+.1}°C、最高は現在より {max_delta:+.1}°C。今日の日較差 {range:.1}°C。{}",
        cue_phrase(&flags)
    );
    Ok((line, flags))
}

fn moisture_line(conditions: &Conditions, reference: DateTime<Utc>) -> Result<(String, Vec<Flag>)> {
    let temperature = read_all(&conditions.temperature_c, reference, 0, HORIZON, "気温")?;
    let humidity = read_all(&conditions.humidity_pct, reference, 0, HORIZON, "湿度")?;
    let dew_point = read_all(&conditions.dew_point_c, reference, 0, HORIZON, "露点")?;
    let humidity_now = round0(value_at(&conditions.humidity_pct, reference, "湿度")?);
    let dew_now = round1(value_at(&conditions.dew_point_c, reference, "露点")?);
    let temp_now = round1(value_at(&conditions.temperature_c, reference, "気温")?);
    let vpd_now = round2(value_at(&conditions.vpd_kpa, reference, "飽差")?);
    let absolute = temperature
        .iter()
        .zip(&dew_point)
        .map(|((_, temp), (_, dew))| round1(absolute_humidity_g_m3(*temp, *dew)))
        .collect::<Vec<_>>();
    let discomforts = temperature
        .iter()
        .zip(&humidity)
        .map(|((_, temp), (_, humid))| round0(discomfort_index(*temp, *humid)))
        .collect::<Vec<_>>();
    let (absolute_min, absolute_max) = bounds(absolute.iter().copied());
    let (dew_min, dew_max) = bounds(dew_point.iter().map(|(_, value)| round1(*value)));
    let humidity_min = humidity
        .iter()
        .map(|(_, value)| round0(*value))
        .fold(f64::INFINITY, f64::min);
    let dew_peak = dew_max;
    let discomfort_peak = discomforts.into_iter().fold(f64::NEG_INFINITY, f64::max);
    let flags = flags_above(&[
        (
            dryness_ah(absolute_min).max(dryness_rh(humidity_min)),
            "乾燥",
        ),
        (muggy_dew(dew_peak).max(muggy_di(discomfort_peak)), "蒸暑"),
    ]);
    let line = format!(
        "湿り気 湿度 {humidity_now:.0}%、露点 {dew_now:.1}°C、絶対湿度 {:.1} g/m³、飽差 {vpd_now:.2} kPa。今後24時間の絶対湿度 {absolute_min:.1}〜{absolute_max:.1} g/m³、露点 {dew_min:.1}〜{dew_max:.1}°C。{}",
        absolute_humidity_g_m3(temp_now, dew_now),
        cue_phrase(&flags)
    );
    Ok((line, flags))
}

fn uv_line(conditions: &Conditions, reference: DateTime<Utc>) -> Result<(String, Vec<Flag>)> {
    let current = round1(value_at(&conditions.uv, reference, "紫外線")?);
    let window = read_all(&conditions.uv, reference, 0, HORIZON, "紫外線")?;
    let peak = window
        .iter()
        .map(|(_, value)| round1(*value))
        .fold(f64::NEG_INFINITY, f64::max);
    let flags = flags_above(&[(uv_cue(peak), "紫外線")]);
    let line = format!(
        "紫外線 現在 {current:.1}（{}）、今後24時間の最大 {peak:.1}（{}）。{}",
        uv_band(current),
        uv_band(peak),
        cue_phrase(&flags)
    );
    Ok((line, flags))
}

fn air_line(
    air: Option<&AirQuality>,
    reference: DateTime<Utc>,
    timezone: Tz,
) -> (String, Vec<Flag>) {
    let Some(air) = air else {
        return (
            "大気質 取得できなかったため、今回は表示しない。".to_owned(),
            Vec::new(),
        );
    };
    let end = reference + TimeDelta::hours(HORIZON);
    let Some((us_time, us_current)) = closest(&air.us_aqi, reference, end, reference) else {
        return ("大気質 この時間帯の値がない。".to_owned(), Vec::new());
    };
    let us_current = round0(us_current);
    let us_peak = round0(max_in(&air.us_aqi, reference, end).unwrap_or(us_current));
    let (eu_time, eu_current) = closest(&air.european_aqi, reference, end, reference)
        .map(|(time, value)| (time, round0(value)))
        .unwrap_or((reference, 0.0));
    let eu_peak = round0(max_in(&air.european_aqi, reference, end).unwrap_or(eu_current));
    let pm = pollutant_pair(&air.pm2_5, reference, end, round1);
    let pm10 = pollutant_pair(&air.pm10, reference, end, round1);
    let ozone = pollutant_pair(&air.ozone, reference, end, round0);
    let no2 = pollutant_pair(&air.nitrogen_dioxide, reference, end, round0);
    let so2 = pollutant_pair(&air.sulphur_dioxide, reference, end, round0);
    let co = pollutant_pair(&air.carbon_monoxide, reference, end, round0);
    let dust = pollutant_pair(&air.dust, reference, end, round1);
    let aod = pollutant_pair(&air.aerosol_optical_depth, reference, end, round2);
    let flags = flags_above(&[
        (us_aqi_cue(us_peak).max(eu_aqi_cue(eu_peak)), "大気質"),
        (dust_cue(dust.1), "粉じん"),
        (aod_cue(aod.1), "もや"),
    ]);
    let line = format!(
        "大気質 US AQI {us_current:.0}（{}{}）、今後最大 {us_peak:.0}。欧州AQI {eu_current:.0}（{}{}、最大 {eu_peak:.0}）。PM2.5 {:.1}（最大 {:.1}）μg/m³、PM10 {:.1}、オゾン {:.0}（最大 {:.0}）、NO2 {:.0}、SO2 {:.0}、CO {:.0}、粉じん {:.1}（最大 {:.1}）μg/m³、AOD {:.2}。{}",
        us_aqi_label(us_current),
        observed_at(us_time, reference, timezone),
        eu_aqi_label(eu_current),
        observed_at(eu_time, reference, timezone),
        pm.0,
        pm.1,
        pm10.0,
        ozone.0,
        ozone.1,
        no2.0,
        so2.0,
        co.0,
        dust.0,
        dust.1,
        aod.0,
        cue_phrase(&flags)
    );
    (line, flags)
}

fn pollen_line(air: Option<&AirQuality>, reference: DateTime<Utc>) -> (String, Vec<Flag>) {
    let Some(air) = air else {
        return (
            "花粉 大気質データがないため、今回は表示しない。".to_owned(),
            Vec::new(),
        );
    };
    let end = reference + TimeDelta::hours(HORIZON);
    let peaks = air
        .pollen
        .iter()
        .filter_map(|kind| {
            max_in(&kind.grains, reference, end).map(|peak| (kind.name, round0(peak)))
        })
        .filter(|(_, peak)| *peak > 0.0)
        .collect::<Vec<_>>();
    let any_samples = air
        .pollen
        .iter()
        .any(|kind| kind.grains.range(reference..=end).next().is_some());
    if !any_samples {
        let flags = Vec::new();
        return (
            format!(
                "花粉 この地点の予報なし（CAMS欧州モデル。スギ・ヒノキは含まない）。{}",
                cue_phrase(&flags)
            ),
            flags,
        );
    }
    if peaks.is_empty() {
        let flags = Vec::new();
        return (
            format!(
                "花粉 検出なし（予報がある種類のみ。スギ・ヒノキは含まない）。{}",
                cue_phrase(&flags)
            ),
            flags,
        );
    }
    let listed = peaks
        .iter()
        .map(|(name, peak)| format!("{name} {peak:.0} 粒/m³（{}）", pollen_band(*peak)))
        .collect::<Vec<_>>()
        .join("、");
    let cue = peaks
        .iter()
        .map(|(_, peak)| pollen_cue(*peak))
        .fold(Cue::Normal, Cue::max);
    let flags = flags_above(&[(cue, "花粉")]);
    (
        format!(
            "花粉 {listed}。スギ・ヒノキは含まない。{}",
            cue_phrase(&flags)
        ),
        flags,
    )
}

fn outlook_line(conditions: &Conditions, reference: DateTime<Utc>) -> Result<(String, Vec<Flag>)> {
    let current_code = code_at(&conditions.weather_code, reference)?;
    let future_codes = read_codes(&conditions.weather_code, reference, 1, HORIZON)?;
    let future_code = dominant(&future_codes);
    let visibility = read_all(&conditions.visibility_m, reference, 0, HORIZON, "視程")?;
    let visibility_min = round0(
        visibility
            .iter()
            .map(|(_, value)| *value)
            .fold(f64::INFINITY, f64::min),
    );
    let cloud = round0(value_at(&conditions.cloud_pct, reference, "雲量")?);
    let wind = round0(value_at(&conditions.wind_kmh, reference, "風速")?);
    let gusts = read_all(&conditions.gust_kmh, reference, 0, HORIZON, "瞬間風速")?;
    let gust_max = round0(
        gusts
            .iter()
            .map(|(_, value)| *value)
            .fold(f64::NEG_INFINITY, f64::max),
    );
    let probabilities = read_all(
        &conditions.precipitation_probability_pct,
        reference,
        1,
        HORIZON,
        "降水確率",
    )?;
    let probability_max = round0(
        probabilities
            .iter()
            .map(|(_, value)| *value)
            .fold(f64::NEG_INFINITY, f64::max),
    );
    let precipitation = read_all(
        &conditions.precipitation_mm,
        reference,
        1,
        HORIZON,
        "降水量",
    )?;
    let precipitation_sum = round1(precipitation.iter().map(|(_, value)| *value).sum());
    let freezing = read_all(
        &conditions.freezing_level_m,
        reference,
        0,
        HORIZON,
        "0°C高度",
    )?;
    let freezing_min = round0(
        freezing
            .iter()
            .map(|(_, value)| *value)
            .fold(f64::INFINITY, f64::min),
    );
    let cape_values = read_all(&conditions.cape_j_kg, reference, 0, HORIZON, "CAPE")?;
    let cape_max = round0(
        cape_values
            .iter()
            .map(|(_, value)| *value)
            .fold(f64::NEG_INFINITY, f64::max),
    );
    let codes = future_codes
        .iter()
        .map(|(_, code)| *code)
        .chain(std::iter::once(current_code));
    let freeze_cue = codes.clone().fold(Cue::Normal, |cue, code| {
        if matches!(code, 56 | 57 | 66 | 67) {
            cue.max(Cue::Caution)
        } else {
            cue
        }
    });
    let clearance = freezing_min - conditions.elevation_m;
    let freeze_cue = freeze_cue.max(if clearance < 0.0 {
        Cue::Caution
    } else if clearance < 300.0 {
        Cue::Slight
    } else {
        Cue::Normal
    });
    let storm = codes.clone().any(|code| matches!(code, 95 | 96 | 99));
    let flags = flags_above(&[
        (fog_cue(visibility_min), "霧"),
        (if storm { Cue::Caution } else { Cue::Normal }, "雷"),
        (freeze_cue, "凍結"),
        (gust_cue(gust_max), "強風"),
    ]);
    let cape_note = if cape_max >= 1000.0 {
        format!("CAPEの最大 {cape_max:.0} J/kg。")
    } else {
        String::new()
    };
    let line = format!(
        "見通し いま{}。今後24時間でもっとも目立つ天気は{}。視程の最小 {}、雲量 {cloud:.0}%、風 {wind:.0} km/h、瞬間風速の最大 {gust_max:.0} km/h。降水確率の最大 {probability_max:.0}%、降水量の合計 {precipitation_sum:.1} mm。0°C高度の最低 {freezing_min:.0} m（標高 {:.0} m）。{cape_note}{}",
        weather_name(current_code),
        weather_name(future_code),
        visibility_text(visibility_min),
        round0(conditions.elevation_m),
        cue_phrase(&flags)
    );
    Ok((line, flags))
}

fn daylight_line(
    conditions: &Conditions,
    reference: DateTime<Utc>,
    timezone: Tz,
) -> Result<String> {
    let today = calendar_day(conditions, reference, timezone)?;
    let next_sunrise = if today.sunset.is_some_and(|sunset| reference >= sunset) {
        let tomorrow = local_date(reference, timezone)
            .succ_opt()
            .context("翌日の日付を計算できません")?;
        conditions
            .days
            .get(&tomorrow)
            .and_then(|day| day.sunrise)
            .map(|sunrise| format!("次の日の出 {}。", local(sunrise, timezone)))
            .unwrap_or_default()
    } else {
        String::new()
    };
    Ok(format!(
        "日照 今日の可照 {}、日の出 {}、日の入 {}。{next_sunrise}",
        hours_minutes(today.daylight_seconds),
        sun_time(today.sunrise, timezone),
        sun_time(today.sunset, timezone)
    ))
}

fn outdoor_line(
    conditions: &Conditions,
    air: Option<&AirQuality>,
    reference: DateTime<Utc>,
    timezone: Tz,
) -> Result<String> {
    let mut scored = Vec::new();
    for offset in 1..=12 {
        let time = reference + TimeDelta::hours(offset);
        let apparent = round1(value_at(&conditions.apparent_c, time, "体感温度")?);
        let uv = round1(value_at(&conditions.uv, time, "紫外線")?);
        let probability = round0(value_at(
            &conditions.precipitation_probability_pct,
            time,
            "降水確率",
        )?);
        let precipitation = round1(value_at(&conditions.precipitation_mm, time, "降水量")?);
        let aqi = air.and_then(|air| air.us_aqi.get(&time).copied().map(round0));
        scored.push(OutdoorHour {
            time,
            apparent,
            uv,
            probability,
            precipitation,
            aqi,
        });
    }
    let use_aqi = scored.iter().any(|hour| hour.aqi.is_some());
    let candidates = scored
        .iter()
        .filter(|hour| !use_aqi || hour.aqi.is_some())
        .collect::<Vec<_>>();
    let chosen = candidates.iter().min_by(|left, right| {
        outdoor_score(left)
            .partial_cmp(&outdoor_score(right))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(left.time.cmp(&right.time))
    });
    let Some(chosen) = chosen else {
        return Ok("屋外の相対的な目安 比較できる時刻がありません。".to_owned());
    };
    let aqi_text = chosen
        .aqi
        .map(|aqi| format!("、US AQI {aqi:.0}"))
        .unwrap_or_default();
    let omitted = if use_aqi {
        ""
    } else {
        "大気質は比較に含めていない。"
    };
    Ok(format!(
        "屋外の相対的な目安 {}（体感 {:.1}°C、紫外線 {:.1}、降水確率 {:.0}%{aqi_text}）。体感が10〜26°Cに近く、紫外線と降水が小さい時刻を、これから12時間の中で比較した。{omitted}",
        local(chosen.time, timezone),
        chosen.apparent,
        chosen.uv,
        chosen.probability
    ))
}

struct OutdoorHour {
    time: DateTime<Utc>,
    apparent: f64,
    uv: f64,
    probability: f64,
    precipitation: f64,
    aqi: Option<f64>,
}

fn outdoor_score(hour: &OutdoorHour) -> f64 {
    let heat = (hour.apparent - 26.0).max(0.0) * 2.0;
    let cold = (10.0 - hour.apparent).max(0.0) * 2.0;
    let aqi = hour.aqi.unwrap_or(0.0) / 25.0;
    heat + cold + hour.uv + aqi + hour.probability / 20.0 + hour.precipitation * 2.0
}

fn calendar_day(
    conditions: &Conditions,
    reference: DateTime<Utc>,
    timezone: Tz,
) -> Result<&CalendarDay> {
    conditions
        .days
        .get(&local_date(reference, timezone))
        .context("今日の日別データがありません")
}

fn gmt_window(reference: DateTime<Utc>) -> (String, String) {
    let horizon = TimeDelta::hours(HORIZON);
    (
        (reference - horizon).format("%Y-%m-%dT%H:%M").to_string(),
        (reference + horizon).format("%Y-%m-%dT%H:%M").to_string(),
    )
}

fn value_at(series: &Samples, time: DateTime<Utc>, label: &str) -> Result<f64> {
    series
        .get(&time)
        .copied()
        .with_context(|| format!("必要な{label}がありません（{time}）"))
}

fn code_at(series: &Codes, time: DateTime<Utc>) -> Result<i32> {
    series
        .get(&time)
        .copied()
        .with_context(|| format!("必要な天気コードがありません（{time}）"))
}

fn read_all(
    series: &Samples,
    reference: DateTime<Utc>,
    from: i64,
    to: i64,
    label: &str,
) -> Result<Vec<(DateTime<Utc>, f64)>> {
    (from..=to)
        .map(|offset| {
            let time = reference + TimeDelta::hours(offset);
            value_at(series, time, label).map(|value| (time, value))
        })
        .collect()
}

fn read_codes(
    series: &Codes,
    reference: DateTime<Utc>,
    from: i64,
    to: i64,
) -> Result<Vec<(DateTime<Utc>, i32)>> {
    (from..=to)
        .map(|offset| {
            let time = reference + TimeDelta::hours(offset);
            code_at(series, time).map(|code| (time, code))
        })
        .collect()
}

fn closest(
    series: &Samples,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    reference: DateTime<Utc>,
) -> Option<(DateTime<Utc>, f64)> {
    series
        .range(start..=end)
        .min_by(|(left_time, _), (right_time, _)| {
            let left = left_time
                .signed_duration_since(reference)
                .num_seconds()
                .unsigned_abs();
            let right = right_time
                .signed_duration_since(reference)
                .num_seconds()
                .unsigned_abs();
            left.cmp(&right).then(left_time.cmp(right_time))
        })
        .map(|(time, value)| (*time, *value))
}

fn max_in(series: &Samples, start: DateTime<Utc>, end: DateTime<Utc>) -> Option<f64> {
    series
        .range(start..=end)
        .map(|(_, value)| *value)
        .reduce(f64::max)
}

fn pollutant_pair(
    series: &Samples,
    reference: DateTime<Utc>,
    end: DateTime<Utc>,
    round: fn(f64) -> f64,
) -> (f64, f64) {
    let current = closest(series, reference, end, reference)
        .map(|(_, value)| round(value))
        .unwrap_or(0.0);
    let peak = max_in(series, reference, end).map(round).unwrap_or(current);
    (current, peak)
}

fn bounds(values: impl Iterator<Item = f64>) -> (f64, f64) {
    values.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), value| {
        (low.min(value), high.max(value))
    })
}

fn flags_above(items: &[(Cue, &'static str)]) -> Vec<Flag> {
    items
        .iter()
        .filter(|(cue, _)| *cue > Cue::Normal)
        .map(|(cue, topic)| Flag { cue: *cue, topic })
        .collect()
}

fn headline(flags: &[Flag]) -> String {
    let mut groups = Vec::new();
    for cue in [Cue::Warning, Cue::Caution, Cue::Slight] {
        let topics = flags
            .iter()
            .filter(|flag| flag.cue == cue)
            .map(|flag| flag.topic)
            .collect::<Vec<_>>();
        if !topics.is_empty() {
            groups.push(format!("{}（{}）", cue.label(), topics.join("・")));
        }
    }
    if groups.is_empty() {
        Cue::Normal.label().to_owned()
    } else {
        groups.join("、")
    }
}

fn cue_phrase(flags: &[Flag]) -> String {
    format!("目安: {}", headline(flags))
}

fn observed_at(time: DateTime<Utc>, reference: DateTime<Utc>, timezone: Tz) -> String {
    if time == reference {
        String::new()
    } else {
        format!("、{}時点", local(time, timezone))
    }
}

fn is_night(time: DateTime<Utc>, timezone: Tz) -> bool {
    let hour = time.with_timezone(&timezone).hour();
    !(7..21).contains(&hour)
}

fn local_date(time: DateTime<Utc>, timezone: Tz) -> NaiveDate {
    time.with_timezone(&timezone).date_naive()
}

fn local(time: DateTime<Utc>, timezone: Tz) -> String {
    time.with_timezone(&timezone)
        .format("%m/%d %H:%M")
        .to_string()
}

fn sun_time(time: Option<DateTime<Utc>>, timezone: Tz) -> String {
    time.map(|time| local(time, timezone))
        .unwrap_or_else(|| "なし".to_owned())
}

fn hours_minutes(seconds: f64) -> String {
    let total = round0(seconds) as i64;
    format!("{}時間{}分", total / 3600, (total % 3600) / 60)
}

fn visibility_text(meters: f64) -> String {
    if meters >= 1000.0 {
        format!("{:.1} km", meters / 1000.0)
    } else {
        format!("{meters:.0} m")
    }
}

fn dominant(codes: &[(DateTime<Utc>, i32)]) -> i32 {
    codes.iter().fold(codes[0].1, |best, (_, code)| {
        if weather_rank(*code) > weather_rank(best) {
            *code
        } else {
            best
        }
    })
}

fn weather_rank(code: i32) -> u8 {
    match code {
        99 => 100,
        96 => 95,
        95 => 90,
        82 => 80,
        67 | 57 => 78,
        66 | 56 => 76,
        75 => 70,
        86 => 68,
        73 => 60,
        65 => 58,
        85 => 55,
        71 | 77 => 50,
        63 => 48,
        81 => 46,
        61 | 80 => 40,
        55 => 35,
        53 => 33,
        51 => 30,
        48 | 45 => 25,
        3 => 10,
        2 => 5,
        1 => 2,
        0 => 0,
        _ => 1,
    }
}

fn weather_name(code: i32) -> &'static str {
    match code {
        0 => "快晴",
        1 => "おおむね晴れ",
        2 => "一部曇り",
        3 => "曇り",
        45 => "霧",
        48 => "着氷性の霧",
        51 => "弱い霧雨",
        53 => "霧雨",
        55 => "強い霧雨",
        56 => "弱い着氷性の霧雨",
        57 => "強い着氷性の霧雨",
        61 => "弱雨",
        63 => "雨",
        65 => "強い雨",
        66 => "弱い凍雨",
        67 => "強い凍雨",
        71 => "弱雪",
        73 => "雪",
        75 => "強い雪",
        77 => "霧雪",
        80 => "弱いにわか雨",
        81 => "にわか雨",
        82 => "激しいにわか雨",
        85 => "弱いにわか雪",
        86 => "強いにわか雪",
        95 => "雷雨",
        96 => "ひょうを伴う雷雨",
        99 => "大きなひょうを伴う雷雨",
        _ => "不明な天気",
    }
}

fn absolute_humidity_g_m3(temperature_c: f64, dew_point_c: f64) -> f64 {
    let vapor_pressure_hpa = 6.112 * ((17.67 * dew_point_c) / (dew_point_c + 243.5)).exp();
    216.679 * vapor_pressure_hpa / (temperature_c + 273.15)
}

fn discomfort_index(temperature_c: f64, humidity_pct: f64) -> f64 {
    0.81 * temperature_c + 0.01 * humidity_pct * (0.99 * temperature_c - 14.3) + 46.3
}

fn round0(value: f64) -> f64 {
    let rounded = value.round();
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn round1(value: f64) -> f64 {
    let rounded = (value * 10.0).round() / 10.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn round2(value: f64) -> f64 {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn heat_apparent(value: f64) -> Cue {
    if value >= 35.0 {
        Cue::Warning
    } else if value >= 31.0 {
        Cue::Caution
    } else if value >= 28.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn heat_wet_bulb(value: f64) -> Cue {
    if value >= 28.0 {
        Cue::Warning
    } else if value >= 25.0 {
        Cue::Caution
    } else if value >= 22.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn cold_cue(value: f64) -> Cue {
    if value <= -15.0 {
        Cue::Warning
    } else if value <= -5.0 {
        Cue::Caution
    } else if value <= 0.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn drop_cue(delta: f64) -> Cue {
    if delta <= -10.0 {
        Cue::Caution
    } else if delta <= -6.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn diurnal_cue(range: f64) -> Cue {
    if range >= 15.0 {
        Cue::Caution
    } else if range >= 12.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn dryness_ah(value: f64) -> Cue {
    if value < 3.0 {
        Cue::Caution
    } else if value < 5.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn dryness_rh(value: f64) -> Cue {
    if value < 20.0 {
        Cue::Caution
    } else if value < 30.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn muggy_dew(value: f64) -> Cue {
    if value >= 24.0 {
        Cue::Warning
    } else if value >= 21.0 {
        Cue::Caution
    } else if value >= 18.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn muggy_di(value: f64) -> Cue {
    if value >= 85.0 {
        Cue::Warning
    } else if value >= 80.0 {
        Cue::Caution
    } else if value >= 75.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn uv_cue(value: f64) -> Cue {
    if value >= 11.0 {
        Cue::Warning
    } else if value >= 8.0 {
        Cue::Caution
    } else if value >= 6.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn uv_band(value: f64) -> &'static str {
    if value >= 11.0 {
        "極端"
    } else if value >= 8.0 {
        "非常に強い"
    } else if value >= 6.0 {
        "強い"
    } else if value >= 3.0 {
        "中程度"
    } else {
        "弱い"
    }
}

fn us_aqi_cue(value: f64) -> Cue {
    if value >= 201.0 {
        Cue::Warning
    } else if value >= 151.0 {
        Cue::Caution
    } else if value >= 101.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn us_aqi_label(value: f64) -> &'static str {
    if value >= 301.0 {
        "危険"
    } else if value >= 201.0 {
        "非常に良くない"
    } else if value >= 151.0 {
        "良くない"
    } else if value >= 101.0 {
        "敏感な人は注意"
    } else if value >= 51.0 {
        "普通"
    } else {
        "良い"
    }
}

fn eu_aqi_cue(value: f64) -> Cue {
    if value > 100.0 {
        Cue::Warning
    } else if value >= 60.0 {
        Cue::Caution
    } else if value >= 40.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn eu_aqi_label(value: f64) -> &'static str {
    if value > 100.0 {
        "極めて悪い"
    } else if value >= 80.0 {
        "非常に悪い"
    } else if value >= 60.0 {
        "悪い"
    } else if value >= 40.0 {
        "中程度"
    } else if value >= 20.0 {
        "並"
    } else {
        "良い"
    }
}

fn dust_cue(value: f64) -> Cue {
    if value >= 400.0 {
        Cue::Warning
    } else if value >= 150.0 {
        Cue::Caution
    } else if value >= 50.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn aod_cue(value: f64) -> Cue {
    if value >= 1.0 {
        Cue::Caution
    } else if value >= 0.4 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn pollen_cue(grains: f64) -> Cue {
    if grains >= 200.0 {
        Cue::Warning
    } else if grains >= 50.0 {
        Cue::Caution
    } else if grains >= 20.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn pollen_band(grains: f64) -> &'static str {
    if grains >= 200.0 {
        "非常に多い"
    } else if grains >= 50.0 {
        "多い"
    } else if grains >= 20.0 {
        "やや多い"
    } else if grains > 0.0 {
        "少ない"
    } else {
        "検出なし"
    }
}

fn fog_cue(meters: f64) -> Cue {
    if meters < 200.0 {
        Cue::Caution
    } else if meters < 1000.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

fn gust_cue(kmh: f64) -> Cue {
    if kmh >= 90.0 {
        Cue::Caution
    } else if kmh >= 70.0 {
        Cue::Slight
    } else {
        Cue::Normal
    }
}

struct HourlyPart {
    elevation_m: f64,
    temperature_c: Samples,
    humidity_pct: Samples,
    dew_point_c: Samples,
    apparent_c: Samples,
    wet_bulb_c: Samples,
    precipitation_mm: Samples,
    precipitation_probability_pct: Samples,
    weather_code: Codes,
    wind_kmh: Samples,
    gust_kmh: Samples,
    uv: Samples,
    visibility_m: Samples,
    cloud_pct: Samples,
    vpd_kpa: Samples,
    cape_j_kg: Samples,
    freezing_level_m: Samples,
}

#[derive(Deserialize)]
struct HourlyWeatherResponse {
    elevation: f64,
    hourly_units: HourlyWeatherUnits,
    hourly: HourlyWeather,
}

#[derive(Deserialize)]
struct HourlyWeatherUnits {
    temperature_2m: String,
    relative_humidity_2m: String,
    dew_point_2m: String,
    apparent_temperature: String,
    wet_bulb_temperature_2m: String,
    precipitation: String,
    precipitation_probability: String,
    weather_code: String,
    wind_speed_10m: String,
    wind_gusts_10m: String,
    uv_index: String,
    visibility: String,
    cloud_cover: String,
    vapour_pressure_deficit: String,
    cape: String,
    freezing_level_height: String,
}

#[derive(Deserialize)]
struct HourlyWeather {
    time: Vec<i64>,
    temperature_2m: Vec<Option<f64>>,
    relative_humidity_2m: Vec<Option<f64>>,
    dew_point_2m: Vec<Option<f64>>,
    apparent_temperature: Vec<Option<f64>>,
    wet_bulb_temperature_2m: Vec<Option<f64>>,
    precipitation: Vec<Option<f64>>,
    precipitation_probability: Vec<Option<f64>>,
    weather_code: Vec<Option<f64>>,
    wind_speed_10m: Vec<Option<f64>>,
    wind_gusts_10m: Vec<Option<f64>>,
    uv_index: Vec<Option<f64>>,
    visibility: Vec<Option<f64>>,
    cloud_cover: Vec<Option<f64>>,
    vapour_pressure_deficit: Vec<Option<f64>>,
    cape: Vec<Option<f64>>,
    freezing_level_height: Vec<Option<f64>>,
}

impl HourlyWeatherResponse {
    fn into_part(self) -> Result<HourlyPart> {
        ensure!(
            in_range(self.elevation, -500.0, 9_000.0),
            "地点の標高が不正です"
        );
        expect_unit(&self.hourly_units.temperature_2m, &["°C"], "気温")?;
        expect_unit(&self.hourly_units.relative_humidity_2m, &["%"], "湿度")?;
        expect_unit(&self.hourly_units.dew_point_2m, &["°C"], "露点")?;
        expect_unit(&self.hourly_units.apparent_temperature, &["°C"], "体感温度")?;
        expect_unit(
            &self.hourly_units.wet_bulb_temperature_2m,
            &["°C"],
            "湿球温度",
        )?;
        expect_unit(&self.hourly_units.precipitation, &["mm"], "降水量")?;
        expect_unit(
            &self.hourly_units.precipitation_probability,
            &["%"],
            "降水確率",
        )?;
        expect_unit(&self.hourly_units.weather_code, &["wmo code"], "天気コード")?;
        expect_unit(&self.hourly_units.wind_speed_10m, &["km/h"], "風速")?;
        expect_unit(&self.hourly_units.wind_gusts_10m, &["km/h"], "瞬間風速")?;
        expect_unit(&self.hourly_units.uv_index, &["", "index"], "紫外線")?;
        expect_unit(&self.hourly_units.visibility, &["m"], "視程")?;
        expect_unit(&self.hourly_units.cloud_cover, &["%"], "雲量")?;
        expect_unit(&self.hourly_units.vapour_pressure_deficit, &["kPa"], "飽差")?;
        expect_unit(&self.hourly_units.cape, &["J/kg"], "CAPE")?;
        expect_unit(&self.hourly_units.freezing_level_height, &["m"], "0°C高度")?;
        let time = &self.hourly.time;
        Ok(HourlyPart {
            elevation_m: self.elevation,
            temperature_c: series(time, &self.hourly.temperature_2m, "気温", -90.0, 60.0)?,
            humidity_pct: series(time, &self.hourly.relative_humidity_2m, "湿度", 0.0, 100.0)?,
            dew_point_c: series(time, &self.hourly.dew_point_2m, "露点", -90.0, 60.0)?,
            apparent_c: series(
                time,
                &self.hourly.apparent_temperature,
                "体感温度",
                -90.0,
                60.0,
            )?,
            wet_bulb_c: series(
                time,
                &self.hourly.wet_bulb_temperature_2m,
                "湿球温度",
                -90.0,
                60.0,
            )?,
            precipitation_mm: series(time, &self.hourly.precipitation, "降水量", 0.0, 1_000.0)?,
            precipitation_probability_pct: series(
                time,
                &self.hourly.precipitation_probability,
                "降水確率",
                0.0,
                100.0,
            )?,
            weather_code: weather_codes(time, &self.hourly.weather_code)?,
            wind_kmh: series(time, &self.hourly.wind_speed_10m, "風速", 0.0, 400.0)?,
            gust_kmh: series(time, &self.hourly.wind_gusts_10m, "瞬間風速", 0.0, 400.0)?,
            uv: series(time, &self.hourly.uv_index, "紫外線", 0.0, 40.0)?,
            visibility_m: series(time, &self.hourly.visibility, "視程", 0.0, 500_000.0)?,
            cloud_pct: series(time, &self.hourly.cloud_cover, "雲量", 0.0, 100.0)?,
            vpd_kpa: series(
                time,
                &self.hourly.vapour_pressure_deficit,
                "飽差",
                0.0,
                10.0,
            )?,
            cape_j_kg: series(time, &self.hourly.cape, "CAPE", 0.0, 10_000.0)?,
            freezing_level_m: series(
                time,
                &self.hourly.freezing_level_height,
                "0°C高度",
                0.0,
                20_000.0,
            )?,
        })
    }
}

#[derive(Deserialize)]
struct DailyWeatherResponse {
    daily_units: DailyWeatherUnits,
    daily: DailyWeather,
}

#[derive(Deserialize)]
struct DailyWeatherUnits {
    temperature_2m_max: String,
    temperature_2m_min: String,
    sunrise: String,
    sunset: String,
    daylight_duration: String,
}

#[derive(Deserialize)]
struct DailyWeather {
    time: Vec<i64>,
    temperature_2m_max: Vec<Option<f64>>,
    temperature_2m_min: Vec<Option<f64>>,
    sunrise: Vec<Option<i64>>,
    sunset: Vec<Option<i64>>,
    daylight_duration: Vec<Option<f64>>,
}

impl DailyWeatherResponse {
    fn into_days(self, timezone: Tz) -> Result<BTreeMap<NaiveDate, CalendarDay>> {
        expect_unit(&self.daily_units.temperature_2m_max, &["°C"], "最高気温")?;
        expect_unit(&self.daily_units.temperature_2m_min, &["°C"], "最低気温")?;
        expect_unit(&self.daily_units.sunrise, &["unixtime"], "日の出")?;
        expect_unit(&self.daily_units.sunset, &["unixtime"], "日の入")?;
        expect_unit(&self.daily_units.daylight_duration, &["s"], "可照時間")?;
        let DailyWeather {
            time,
            temperature_2m_max,
            temperature_2m_min,
            sunrise,
            sunset,
            daylight_duration,
        } = self.daily;
        ensure!(
            time.len() == temperature_2m_max.len()
                && time.len() == temperature_2m_min.len()
                && time.len() == sunrise.len()
                && time.len() == sunset.len()
                && time.len() == daylight_duration.len(),
            "Open-Meteoの日別データの件数が一致しません"
        );
        ensure!(
            time.windows(2).all(|pair| pair[0] < pair[1]),
            "Open-Meteoの日別時刻が昇順に並んでいません"
        );
        let mut days = BTreeMap::new();
        for index in 0..time.len() {
            let date = DateTime::from_timestamp(time[index], 0)
                .context("Open-Meteoの時刻が範囲外です")?
                .with_timezone(&timezone)
                .date_naive();
            let (Some(temp_max), Some(temp_min), Some(daylight)) = (
                ranged(temperature_2m_max[index], -90.0, 60.0, "最高気温")?,
                ranged(temperature_2m_min[index], -90.0, 60.0, "最低気温")?,
                ranged(daylight_duration[index], 0.0, 86_400.0, "可照時間")?,
            ) else {
                continue;
            };
            ensure!(temp_max >= temp_min, "Open-Meteoの日較差が不正です");
            let day = CalendarDay {
                temp_max_c: temp_max,
                temp_min_c: temp_min,
                sunrise: unix_opt(sunrise[index])?,
                sunset: unix_opt(sunset[index])?,
                daylight_seconds: daylight,
            };
            ensure!(
                days.insert(date, day).is_none(),
                "Open-Meteoの日別の日付が重複しています"
            );
        }
        Ok(days)
    }
}

#[derive(Deserialize)]
struct AirResponse {
    hourly_units: AirUnits,
    hourly: AirHourly,
}

#[derive(Deserialize)]
struct AirUnits {
    pm2_5: String,
    pm10: String,
    ozone: String,
    nitrogen_dioxide: String,
    sulphur_dioxide: String,
    carbon_monoxide: String,
    dust: String,
    us_aqi: String,
    european_aqi: String,
    aerosol_optical_depth: String,
    grass_pollen: String,
    mugwort_pollen: String,
    ragweed_pollen: String,
    birch_pollen: String,
    alder_pollen: String,
    olive_pollen: String,
}

#[derive(Deserialize)]
struct AirHourly {
    time: Vec<i64>,
    pm2_5: Vec<Option<f64>>,
    pm10: Vec<Option<f64>>,
    ozone: Vec<Option<f64>>,
    nitrogen_dioxide: Vec<Option<f64>>,
    sulphur_dioxide: Vec<Option<f64>>,
    carbon_monoxide: Vec<Option<f64>>,
    dust: Vec<Option<f64>>,
    us_aqi: Vec<Option<f64>>,
    european_aqi: Vec<Option<f64>>,
    aerosol_optical_depth: Vec<Option<f64>>,
    grass_pollen: Vec<Option<f64>>,
    mugwort_pollen: Vec<Option<f64>>,
    ragweed_pollen: Vec<Option<f64>>,
    birch_pollen: Vec<Option<f64>>,
    alder_pollen: Vec<Option<f64>>,
    olive_pollen: Vec<Option<f64>>,
}

impl AirResponse {
    fn into_air(self) -> Result<AirQuality> {
        let microgram = ["μg/m³", "µg/m³"];
        expect_unit(&self.hourly_units.pm2_5, &microgram, "PM2.5")?;
        expect_unit(&self.hourly_units.pm10, &microgram, "PM10")?;
        expect_unit(&self.hourly_units.ozone, &microgram, "オゾン")?;
        expect_unit(&self.hourly_units.nitrogen_dioxide, &microgram, "NO2")?;
        expect_unit(&self.hourly_units.sulphur_dioxide, &microgram, "SO2")?;
        expect_unit(&self.hourly_units.carbon_monoxide, &microgram, "CO")?;
        expect_unit(&self.hourly_units.dust, &microgram, "粉じん")?;
        expect_unit(&self.hourly_units.us_aqi, &["USAQI"], "US AQI")?;
        expect_unit(&self.hourly_units.european_aqi, &["EAQI"], "欧州AQI")?;
        expect_unit(
            &self.hourly_units.aerosol_optical_depth,
            &["", "index"],
            "AOD",
        )?;
        let grains = ["grains/m³", "grains/m3"];
        expect_unit(&self.hourly_units.grass_pollen, &grains, "イネ科花粉")?;
        expect_unit(&self.hourly_units.mugwort_pollen, &grains, "ヨモギ花粉")?;
        expect_unit(&self.hourly_units.ragweed_pollen, &grains, "ブタクサ花粉")?;
        expect_unit(&self.hourly_units.birch_pollen, &grains, "カバノキ花粉")?;
        expect_unit(&self.hourly_units.alder_pollen, &grains, "ハンノキ花粉")?;
        expect_unit(&self.hourly_units.olive_pollen, &grains, "オリーブ花粉")?;
        let time = &self.hourly.time;
        let pollen = |name, values| -> Result<Pollen> {
            Ok(Pollen {
                name,
                grains: series(time, values, name, 0.0, 20_000.0)?,
            })
        };
        Ok(AirQuality {
            us_aqi: series(time, &self.hourly.us_aqi, "US AQI", 0.0, 2_000.0)?,
            european_aqi: series(time, &self.hourly.european_aqi, "欧州AQI", 0.0, 2_000.0)?,
            pm2_5: series(time, &self.hourly.pm2_5, "PM2.5", 0.0, 2_000.0)?,
            pm10: series(time, &self.hourly.pm10, "PM10", 0.0, 5_000.0)?,
            ozone: series(time, &self.hourly.ozone, "オゾン", 0.0, 2_000.0)?,
            nitrogen_dioxide: series(time, &self.hourly.nitrogen_dioxide, "NO2", 0.0, 5_000.0)?,
            sulphur_dioxide: series(time, &self.hourly.sulphur_dioxide, "SO2", 0.0, 5_000.0)?,
            carbon_monoxide: series(time, &self.hourly.carbon_monoxide, "CO", 0.0, 100_000.0)?,
            dust: series(time, &self.hourly.dust, "粉じん", 0.0, 5_000.0)?,
            aerosol_optical_depth: series(
                time,
                &self.hourly.aerosol_optical_depth,
                "AOD",
                0.0,
                10.0,
            )?,
            pollen: vec![
                pollen("イネ科", &self.hourly.grass_pollen)?,
                pollen("ヨモギ", &self.hourly.mugwort_pollen)?,
                pollen("ブタクサ", &self.hourly.ragweed_pollen)?,
                pollen("カバノキ", &self.hourly.birch_pollen)?,
                pollen("ハンノキ", &self.hourly.alder_pollen)?,
                pollen("オリーブ", &self.hourly.olive_pollen)?,
            ],
        })
    }
}

fn series(
    time: &[i64],
    values: &[Option<f64>],
    label: &str,
    min: f64,
    max: f64,
) -> Result<Samples> {
    ensure!(
        time.len() == values.len(),
        "Open-Meteoの時刻と{label}の件数が一致しません"
    );
    ensure!(
        time.windows(2).all(|pair| pair[0] < pair[1]),
        "Open-Meteoの時刻が昇順に並んでいません"
    );
    let mut points = BTreeMap::new();
    for (&timestamp, value) in time.iter().zip(values) {
        let Some(value) = ranged(*value, min, max, label)? else {
            continue;
        };
        let instant =
            DateTime::from_timestamp(timestamp, 0).context("Open-Meteoの時刻が範囲外です")?;
        points.insert(instant, value);
    }
    Ok(points)
}

fn weather_codes(time: &[i64], values: &[Option<f64>]) -> Result<Codes> {
    ensure!(
        time.len() == values.len(),
        "Open-Meteoの時刻と天気コードの件数が一致しません"
    );
    ensure!(
        time.windows(2).all(|pair| pair[0] < pair[1]),
        "Open-Meteoの時刻が昇順に並んでいません"
    );
    let mut points = BTreeMap::new();
    for (&timestamp, value) in time.iter().zip(values) {
        let Some(value) = value else { continue };
        let code =
            integer_code(*value).context("Open-Meteoの天気コードに不正な値が含まれています")?;
        let instant =
            DateTime::from_timestamp(timestamp, 0).context("Open-Meteoの時刻が範囲外です")?;
        points.insert(instant, code);
    }
    Ok(points)
}

fn ranged(value: Option<f64>, min: f64, max: f64, label: &str) -> Result<Option<f64>> {
    match value {
        None => Ok(None),
        Some(value) if in_range(value, min, max) => Ok(Some(value)),
        Some(_) => bail!("Open-Meteoの{label}に不正な値が含まれています"),
    }
}

fn integer_code(value: f64) -> Option<i32> {
    if !value.is_finite() {
        return None;
    }
    let rounded = value.round();
    if (rounded - value).abs() > 1e-6 {
        return None;
    }
    let code = rounded as i32;
    (0..=99).contains(&code).then_some(code)
}

fn unix_opt(value: Option<i64>) -> Result<Option<DateTime<Utc>>> {
    value
        .map(|timestamp| {
            DateTime::from_timestamp(timestamp, 0).context("Open-Meteoの時刻が範囲外です")
        })
        .transpose()
}

fn expect_unit(unit: &str, expected: &[&str], label: &str) -> Result<()> {
    ensure!(
        unit.len() <= 32 && expected.contains(&unit),
        "{label}の単位が想定と違います"
    );
    Ok(())
}

fn in_range(value: f64, min: f64, max: f64) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn reference() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 18, 0, 0).unwrap()
    }

    fn tokyo() -> Tz {
        chrono_tz::Asia::Tokyo
    }

    fn flat(value: f64) -> Samples {
        (-24..=24)
            .map(|offset| (reference() + TimeDelta::hours(offset), value))
            .collect()
    }

    fn flat_codes(code: i32) -> Codes {
        (-24..=24)
            .map(|offset| (reference() + TimeDelta::hours(offset), code))
            .collect()
    }

    fn at(offset: i64) -> DateTime<Utc> {
        reference() + TimeDelta::hours(offset)
    }

    fn comfortable() -> Conditions {
        let mut days = BTreeMap::new();
        for day in 2..=3 {
            days.insert(
                NaiveDate::from_ymd_opt(2026, 1, day).unwrap(),
                CalendarDay {
                    temp_max_c: 20.0,
                    temp_min_c: 12.0,
                    sunrise: Some(Utc.with_ymd_and_hms(2026, 1, day - 1, 21, 51, 0).unwrap()),
                    sunset: Some(Utc.with_ymd_and_hms(2026, 1, day, 7, 38, 0).unwrap()),
                    daylight_seconds: 36_000.0,
                },
            );
        }
        Conditions {
            elevation_m: 40.0,
            temperature_c: flat(18.0),
            humidity_pct: flat(50.0),
            dew_point_c: flat(7.0),
            apparent_c: flat(17.0),
            wet_bulb_c: flat(12.0),
            precipitation_mm: flat(0.0),
            precipitation_probability_pct: flat(0.0),
            weather_code: flat_codes(1),
            wind_kmh: flat(8.0),
            gust_kmh: flat(20.0),
            uv: flat(1.0),
            visibility_m: flat(20_000.0),
            cloud_pct: flat(40.0),
            vpd_kpa: flat(0.8),
            cape_j_kg: flat(100.0),
            freezing_level_m: flat(3_000.0),
            days,
        }
    }

    fn calm_air() -> AirQuality {
        let pollen = [
            "イネ科",
            "ヨモギ",
            "ブタクサ",
            "カバノキ",
            "ハンノキ",
            "オリーブ",
        ]
        .into_iter()
        .map(|name| Pollen {
            name,
            grains: Samples::new(),
        })
        .collect();
        AirQuality {
            us_aqi: flat(30.0),
            european_aqi: flat(15.0),
            pm2_5: flat(8.0),
            pm10: flat(12.0),
            ozone: flat(40.0),
            nitrogen_dioxide: flat(10.0),
            sulphur_dioxide: flat(1.0),
            carbon_monoxide: flat(200.0),
            dust: flat(1.0),
            aerosol_optical_depth: flat(0.1),
            pollen,
        }
    }

    fn summary(conditions: &Conditions, air: Option<&AirQuality>) -> HealthSummary {
        summarize(conditions, air, reference(), tokyo()).unwrap()
    }

    #[test]
    fn computes_absolute_humidity_and_discomfort_index() {
        assert!((absolute_humidity_g_m3(20.0, 10.0) - 9.070_505_9).abs() < 0.001);
        assert!((discomfort_index(25.0, 60.0) - 72.82).abs() < 0.001);
    }

    #[test]
    fn keeps_a_comfortable_sample_at_normal() {
        let summary = summary(&comfortable(), Some(&calm_air()));
        assert_eq!(summary.headline, "通常");
        assert!(summary.body.contains("体感 17.0°C"), "{}", summary.body);
        assert!(
            summary
                .body
                .contains("夜（21時から7時前）の最低体感 17.0°C")
        );
        assert!(summary.body.contains("今日の日較差 8.0°C"));
        assert!(summary.body.contains("花粉 この地点の予報なし"));
        assert!(summary.body.contains("日の出 01/02 06:51"));
        assert!(summary.body.contains("日の入 01/02 16:38"));
        assert!(summary.body.contains("今日の可照 10時間0分"));
        assert!(summary.body.contains("診断や症状の予測ではない"));
        assert!(summary.body.chars().count() < 2_500);
    }

    #[test]
    fn warns_for_heat_cold_and_upcoming_uv() {
        let mut conditions = comfortable();
        conditions.apparent_c.insert(at(4), 36.0);
        conditions.apparent_c.insert(at(8), -6.0);
        conditions.uv.insert(at(6), 8.4);
        let summary = summary(&conditions, Some(&calm_air()));
        assert_eq!(summary.headline, "警戒（暑さ）、注意（寒さ・紫外線）");
        assert!(summary.body.contains("非常に強い"), "{}", summary.body);
    }

    #[test]
    fn flags_dry_air_muggy_air_and_a_large_temperature_drop() {
        let mut dry = comfortable();
        dry.humidity_pct = flat(15.0);
        assert!(summary(&dry, Some(&calm_air())).headline.contains("乾燥"));

        let mut muggy = comfortable();
        muggy.temperature_c.insert(at(5), 32.0);
        muggy.humidity_pct.insert(at(5), 80.0);
        muggy.dew_point_c.insert(at(5), 25.0);
        let muggy = summary(&muggy, Some(&calm_air()));
        assert!(muggy.headline.contains("蒸暑"), "{}", muggy.headline);

        let mut dropping = comfortable();
        dropping.temperature_c.insert(at(-24), 30.0);
        assert!(
            summary(&dropping, Some(&calm_air()))
                .headline
                .contains("気温変化")
        );
    }

    #[test]
    fn reports_air_quality_pollen_dust_and_a_degraded_fetch() {
        let mut air = calm_air();
        air.us_aqi.insert(at(0), 160.0);
        air.dust.insert(at(3), 180.0);
        air.pollen[0].grains.insert(at(2), 30.0);
        let present = summary(&comfortable(), Some(&air));
        assert_eq!(present.headline, "注意（大気質・粉じん）、やや注意（花粉）");
        assert!(
            present.body.contains("イネ科 30 粒/m³（やや多い）"),
            "{}",
            present.body
        );

        let missing = summary(&comfortable(), None);
        assert_eq!(missing.headline, "通常");
        assert!(missing.body.contains("大気質 取得できなかったため"));
        assert!(missing.body.contains("花粉 大気質データがないため"));
    }

    #[test]
    fn picks_the_earliest_lower_score_hour_and_names_storms() {
        let mut conditions = comfortable();
        conditions.uv.insert(at(1), 7.0);
        conditions.uv.insert(at(4), 0.5);
        let mut air = calm_air();
        air.us_aqi.insert(at(1), 120.0);
        air.us_aqi.insert(at(4), 10.0);
        let picked = summary(&conditions, Some(&air));
        assert!(
            picked.body.contains("屋外の相対的な目安 01/02 07:00"),
            "{}",
            picked.body
        );

        conditions.weather_code.insert(at(3), 95);
        conditions.visibility_m.insert(at(2), 150.0);
        let storm = summary(&conditions, Some(&air));
        assert!(storm.headline.contains("雷"), "{}", storm.headline);
        assert!(storm.headline.contains("霧"));
        assert!(storm.body.contains("雷雨"));
    }

    #[test]
    fn shows_the_next_sunrise_after_sunset() {
        let mut conditions = comfortable();
        conditions
            .days
            .get_mut(&NaiveDate::from_ymd_opt(2026, 1, 2).unwrap())
            .unwrap()
            .sunset = Some(Utc.with_ymd_and_hms(2026, 1, 1, 16, 0, 0).unwrap());
        let summary = summary(&conditions, Some(&calm_air()));
        assert!(
            summary.body.contains("次の日の出 01/03 06:51"),
            "{}",
            summary.body
        );
    }

    #[test]
    fn reports_missing_temperature_and_missing_calendar_day() {
        let mut conditions = comfortable();
        conditions.temperature_c.remove(&at(2));
        assert_eq!(
            summarize(&conditions, Some(&calm_air()), reference(), tokyo())
                .err()
                .unwrap()
                .to_string(),
            "必要な気温がありません（2026-01-01 20:00:00 UTC）"
        );

        conditions = comfortable();
        conditions
            .days
            .remove(&NaiveDate::from_ymd_opt(2026, 1, 2).unwrap());
        assert_eq!(
            summarize(&conditions, Some(&calm_air()), reference(), tokyo())
                .err()
                .unwrap()
                .to_string(),
            "今日の日別データがありません"
        );
    }

    #[test]
    fn decodes_hourly_weather_and_skips_null_points() {
        let payload = r#"{
            "elevation": 40.0,
            "hourly_units": {
                "temperature_2m": "°C",
                "relative_humidity_2m": "%",
                "dew_point_2m": "°C",
                "apparent_temperature": "°C",
                "wet_bulb_temperature_2m": "°C",
                "precipitation": "mm",
                "precipitation_probability": "%",
                "weather_code": "wmo code",
                "wind_speed_10m": "km/h",
                "wind_gusts_10m": "km/h",
                "uv_index": "",
                "visibility": "m",
                "cloud_cover": "%",
                "vapour_pressure_deficit": "kPa",
                "cape": "J/kg",
                "freezing_level_height": "m"
            },
            "hourly": {
                "time": [1767312000, 1767315600],
                "temperature_2m": [1.5, null],
                "relative_humidity_2m": [40, 41],
                "dew_point_2m": [-2.0, -1.0],
                "apparent_temperature": [0.5, 0.4],
                "wet_bulb_temperature_2m": [0.2, 0.3],
                "precipitation": [0.0, 0.2],
                "precipitation_probability": [0, 10],
                "weather_code": [1, 3],
                "wind_speed_10m": [5, 6],
                "wind_gusts_10m": [12, 14],
                "uv_index": [0.0, 0.4],
                "visibility": [20000, 18000],
                "cloud_cover": [10, 80],
                "vapour_pressure_deficit": [0.4, 0.5],
                "cape": [0, 20],
                "freezing_level_height": [2500, 2400]
            }
        }"#;
        let part: HourlyWeatherResponse = serde_json::from_str(payload).unwrap();
        let part = part.into_part().unwrap();
        assert_eq!(part.elevation_m, 40.0);
        assert_eq!(part.temperature_c.len(), 1);
        assert_eq!(
            part.temperature_c[&Utc.with_ymd_and_hms(2026, 1, 2, 0, 0, 0).unwrap()],
            1.5
        );
        assert_eq!(part.weather_code.len(), 2);
    }

    #[test]
    fn rejects_unexpected_units_and_non_finite_values() {
        let mut payload = serde_json::json!({
            "elevation": 40.0,
            "hourly_units": {
                "temperature_2m": "°F",
                "relative_humidity_2m": "%",
                "dew_point_2m": "°C",
                "apparent_temperature": "°C",
                "wet_bulb_temperature_2m": "°C",
                "precipitation": "mm",
                "precipitation_probability": "%",
                "weather_code": "wmo code",
                "wind_speed_10m": "km/h",
                "wind_gusts_10m": "km/h",
                "uv_index": "",
                "visibility": "m",
                "cloud_cover": "%",
                "vapour_pressure_deficit": "kPa",
                "cape": "J/kg",
                "freezing_level_height": "m"
            },
            "hourly": {
                "time": [1767312000],
                "temperature_2m": [1.0],
                "relative_humidity_2m": [40.0],
                "dew_point_2m": [0.0],
                "apparent_temperature": [0.0],
                "wet_bulb_temperature_2m": [0.0],
                "precipitation": [0.0],
                "precipitation_probability": [0.0],
                "weather_code": [1.0],
                "wind_speed_10m": [1.0],
                "wind_gusts_10m": [1.0],
                "uv_index": [0.0],
                "visibility": [1000.0],
                "cloud_cover": [0.0],
                "vapour_pressure_deficit": [0.1],
                "cape": [0.0],
                "freezing_level_height": [1000.0]
            }
        });
        let response: HourlyWeatherResponse = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(
            response.into_part().err().unwrap().to_string(),
            "気温の単位が想定と違います"
        );

        payload["hourly_units"]["temperature_2m"] = serde_json::json!("°C");
        payload["hourly"]["temperature_2m"] = serde_json::json!([null]);
        payload["hourly"]["dew_point_2m"] = serde_json::json!([100.0]);
        let response: HourlyWeatherResponse = serde_json::from_value(payload).unwrap();
        assert_eq!(
            response.into_part().err().unwrap().to_string(),
            "Open-Meteoの露点に不正な値が含まれています"
        );
    }

    #[test]
    fn decodes_sparse_air_quality_and_pollen() {
        let payload = r#"{
            "hourly_units": {
                "pm2_5": "μg/m³",
                "pm10": "µg/m³",
                "ozone": "μg/m³",
                "nitrogen_dioxide": "μg/m³",
                "sulphur_dioxide": "μg/m³",
                "carbon_monoxide": "μg/m³",
                "dust": "μg/m³",
                "us_aqi": "USAQI",
                "european_aqi": "EAQI",
                "aerosol_optical_depth": "",
                "grass_pollen": "grains/m³",
                "mugwort_pollen": "grains/m³",
                "ragweed_pollen": "grains/m³",
                "birch_pollen": "grains/m³",
                "alder_pollen": "grains/m³",
                "olive_pollen": "grains/m³"
            },
            "hourly": {
                "time": [1767312000, 1767315600],
                "pm2_5": [8.5, null],
                "pm10": [10.0, 11.0],
                "ozone": [30.0, 32.0],
                "nitrogen_dioxide": [4.0, 5.0],
                "sulphur_dioxide": [1.0, 1.0],
                "carbon_monoxide": [180.0, 190.0],
                "dust": [0.0, 2.0],
                "us_aqi": [22.0, 24.0],
                "european_aqi": [8.0, 9.0],
                "aerosol_optical_depth": [0.12, 0.2],
                "grass_pollen": [null, 12.0],
                "mugwort_pollen": [null, null],
                "ragweed_pollen": [null, null],
                "birch_pollen": [null, null],
                "alder_pollen": [null, null],
                "olive_pollen": [null, null]
            }
        }"#;
        let air: AirResponse = serde_json::from_str(payload).unwrap();
        let air = air.into_air().unwrap();
        assert_eq!(air.pm2_5.len(), 1);
        assert_eq!(air.pollen[0].grains.len(), 1);
        assert!(air.pollen[1].grains.is_empty());
    }
}
