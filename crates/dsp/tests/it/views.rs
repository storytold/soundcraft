//! The window descriptions agree with the plugins: each band's node moves the part of the curve the
//! band's own parameters shape.

use soundcraft_dsp::{EqView, PluginInfo, PluginView, Unit};

const SR: f32 = 48_000.0;

fn eq_views() -> Vec<(&'static PluginInfo, &'static EqView)> {
    soundcraft_dsp::plugins()
        .iter()
        .filter_map(|info| match info.view() {
            Some(PluginView::Eq(view)) => Some((*info, view)),
            _ => None,
        })
        .collect()
}

/// Two frequencies inside the parameter's range and the audible band, near its two ends: at least one
/// is far from the default, so a node wired to another band's frequency would act in the wrong place.
fn ends(info: &PluginInfo, id: &str) -> [f32; 2] {
    let p = info.param(id).unwrap();
    [(p.min * 1.5).max(40.0), (p.max / 1.5).min(12_000.0)]
}

#[test]
fn both_equalizers_describe_their_bands() {
    let ids: Vec<&str> = eq_views().iter().map(|(info, _)| info.id).collect();
    assert!(ids.contains(&"eq_7band") && ids.contains(&"eq_1band"), "{ids:?}");
    for (info, view) in eq_views() {
        assert!(!view.bands.is_empty(), "{}", info.id);
        for band in view.bands {
            let unit = |id: &str| info.param(id).map(|p| p.unit);
            assert_eq!(unit(band.freq), Some(Unit::Hz), "{} {}", info.id, band.label);
            assert!(band.gain.is_none_or(|g| unit(g) == Some(Unit::Db)), "{} {}", info.id, band.label);
            assert!(band.q.is_none_or(|q| unit(q) == Some(Unit::None)), "{} {}", info.id, band.label);
            assert!(band.on.is_none_or(|on| unit(on) == Some(Unit::Toggle)), "{} {}", info.id, band.label);
            assert!(band.gain_when.as_ref().is_none_or(|w| unit(w.param) == Some(Unit::Choice)), "{} {}", info.id, band.label);
        }
    }
}

#[test]
fn a_lone_band_shapes_the_curve_at_its_node() {
    for (info, view) in eq_views() {
        for (band, f) in view.bands.iter().flat_map(|b| ends(info, b.freq).map(|f| (b, f))) {
            let mut params: Vec<(&str, f32)> = vec![(band.freq, f)];
            if let Some(on) = band.on {
                params.push((on, 1.0));
            }
            let resp = |params: &[(&str, f32)], at: f32| (view.response)(params, &[at], SR)[0];
            let far = [f / 64.0, f * 64.0].map(|x| x.clamp(10.0, 23_000.0));
            match band.gain {
                Some(gain) => {
                    for g in [9.0f32, -9.0] {
                        let mut set = params.clone();
                        set.push((gain, g));
                        let at = resp(&set, f);
                        // At the node the curve has moved at least 45% of the way to the band's gain, in its direction, and no further.
                        assert!(
                            at * g.signum() >= 0.45 * g.abs() && at * g.signum() <= g.abs() + 0.1,
                            "{} {} at {f} Hz: {at} for {g}",
                            info.id,
                            band.label
                        );
                        // Far to one side the band leaves the curve flat: the node is where it acts.
                        let flat = far.iter().map(|&x| resp(&set, x).abs()).fold(f32::INFINITY, f32::min);
                        assert!(flat < 0.1 * g.abs(), "{} {}: {flat}", info.id, band.label);
                    }
                }
                None => {
                    // A pass filter cuts at its node and passes far to one side.
                    let at = resp(&params, f);
                    let passed = far.iter().map(|&x| resp(&params, x)).fold(f32::NEG_INFINITY, f32::max);
                    assert!(at < -1.0 && passed > -0.5, "{} {}: {at} at the node, {passed} far away", info.id, band.label);
                }
            }
        }
    }
}

#[test]
fn a_band_has_a_gain_exactly_when_its_gain_changes_the_sound() {
    for (info, view) in eq_views() {
        for band in view.bands {
            let Some(gain) = band.gain else { continue };
            let choices: Vec<Option<(&str, f32)>> = match &band.gain_when {
                Some(when) => (0..info.param(when.param).unwrap().choices.len()).map(|c| Some((when.param, c as f32))).collect(),
                None => vec![None],
            };
            let [f, _] = ends(info, band.freq);
            for choice in choices {
                let base: Vec<(&str, f32)> = choice.into_iter().chain([(band.freq, f)]).collect();
                let with_gain: Vec<(&str, f32)> = base.iter().copied().chain([(gain, 12.0)]).collect();
                let probe = [f / 2.0, f, f * 2.0];
                let moved = (view.response)(&base, &probe, SR).iter().zip((view.response)(&with_gain, &probe, SR)).any(|(a, b)| (a - b).abs() > 0.5);
                assert_eq!(band.has_gain(info, &base), moved, "{} {} {choice:?}", info.id, band.label);
            }
        }
    }
}
