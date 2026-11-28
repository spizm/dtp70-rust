//! Tests of the colour maths. Reference numbers are `ArgyllCMS` output
//! (`xsp2cie` with D50, the CIE 1931 2 degree observer and clamping;
//! `xspec_convert_xrga()` unpolarised), printed to 12 digits.

#![expect(clippy::unreadable_literal, reason = "reference numbers as Argyll printed them")]

use super::CalibrationStandard::{self, Gmdi, Xrdi, Xrga};
use super::*;

/// Largest difference to Argyll's numbers printed to 12 digits.
const REFERENCE_LIMIT: f64 = 1.0e-8;

/// The three reference spectra, in percent.
fn reference_percent(which: usize) -> PerBand<f64> {
    PerBand::from_fn(|band| {
        let i = band.index();
        match which {
            0 => 10.0 + 5.0 * i as f64,
            1 => {
                if i == 7 {
                    90.0
                } else {
                    5.0
                }
            }
            _ => 50.0 + 40.0 * ((i * 7) % 5) as f64 / 4.0 - 20.0,
        }
    })
}

/// A spectrum of the same fraction in every band.
fn flat(fraction: f64) -> Spectrum {
    Spectrum::from(PerBand::new([fraction; Band::COUNT]))
}

fn spectrum(which: usize) -> Spectrum {
    spectrum_from_percent(reference_percent(which))
}

const REFERENCE_XYZ: [[f64; 3]; 3] = [
    [52.133142351532, 50.102670570813, 20.142190279034],
    [9.586488752648, 20.672132240046, 4.444513905957],
    [48.023372192194, 50.624783097710, 43.757885921733],
];

#[test]
fn xyz_matches_argyll_xsp2cie() {
    for (which, expected) in REFERENCE_XYZ.iter().enumerate() {
        let xyz = spectrum(which).to_xyz().to_array();
        for (got, want) in xyz.iter().zip(expected) {
            assert!((got - want).abs() <= REFERENCE_LIMIT, "spectrum {which}: {got} vs {want}");
        }
    }
}

#[test]
fn perfect_diffuser_is_d50_white() {
    let xyz = flat(1.0).to_xyz();
    assert!((xyz.y - 100.0).abs() < 1.0e-9, "Y {}", xyz.y);
    // D50 white from the ICC specification, percent.
    assert!((xyz.x - 96.42).abs() < 0.5, "X {}", xyz.x);
    assert!((xyz.z - 82.49).abs() < 0.5, "Z {}", xyz.z);
}

#[test]
fn flat_spectrum_scales_y() {
    let xyz = flat(0.8).to_xyz();
    assert!((xyz.y - 80.0).abs() < 1.0e-9);
}

#[test]
fn clamping_sets_negative_components_to_zero() {
    let s = Spectrum::from(PerBand::from_fn(|band| if band.index() < 6 { -0.5 } else { 0.01 }));
    assert!(s.to_xyz_unclamped().z < 0.0);
    assert_eq!(s.to_xyz().z, 0.0);
}

#[test]
fn non_finite_spectra_are_detected() {
    let mut values = PerBand::new([0.5; Band::COUNT]);
    assert!(Spectrum::from(values).is_finite());
    values[Band::ALL[3]] = f64::NAN;
    assert!(!Spectrum::from(values).is_finite());
}

#[test]
fn percent_and_fraction_round_trip() {
    let s = spectrum(2);
    for (a, b) in s.percent().values().zip(reference_percent(2).values()) {
        assert!((a - b).abs() < 1.0e-12);
    }
}

#[test]
fn wavelengths() {
    let [first, second, .., last] = Band::ALL.map(|band| Nanometres::from(band).get());
    assert_eq!((first, second, last), (400.0, 420.0, 700.0));
    assert_eq!((FIRST_BAND.get(), LAST_BAND.get()), (400.0, 700.0));
}

/// Argyll's `xspec_convert_xrga()` (unpolarised) for the reference spectra:
/// spectrum, from, to, destination bands in percent.
const REFERENCE_XRGA: [(usize, CalibrationStandard, CalibrationStandard, [f64; Band::COUNT]); 18] = [
    (
        0,
        Xrdi,
        Gmdi,
        [
            9.722675828468,
            14.745755970468,
            19.758836112468,
            24.761916254468,
            29.754996396468,
            34.738076538468,
            39.711156680468,
            44.674236822468,
            49.627316964468,
            54.570397106468,
            59.503477248468,
            64.426557390468,
            69.339637532468,
            74.242717674468,
            79.135797816468,
            84.018877958468,
        ],
    ),
    (
        0,
        Xrdi,
        Xrga,
        [
            9.937153421145,
            14.948478431645,
            19.954803442145,
            24.956128452645,
            29.952453463145,
            34.943778473645,
            39.930103484145,
            44.911428494645,
            49.887753505145,
            54.859078515645,
            59.825403526145,
            64.786728536645,
            69.743053547145,
            74.694378557645,
            79.640703568145,
            84.582028578645,
        ],
    ),
    (
        0,
        Gmdi,
        Xrdi,
        [
            10.272992041532,
            15.251072183532,
            20.239152325532,
            25.237232467532,
            30.245312609532,
            35.263392751532,
            40.291472893532,
            45.329553035532,
            50.377633177532,
            55.435713319532,
            60.503793461532,
            65.581873603532,
            70.669953745532,
            75.768033887532,
            80.876114029532,
            85.994194171532,
        ],
    ),
    (
        0,
        Gmdi,
        Xrga,
        [
            10.211767806714,
            15.200717832589,
            20.194667858464,
            25.193617884339,
            30.197567910214,
            35.206517936089,
            40.220467961964,
            45.239417987839,
            50.263368013714,
            55.292318039589,
            60.326268065464,
            65.365218091339,
            70.409168117214,
            75.458118143089,
            80.512068168964,
            85.571018194839,
        ],
    ),
    (
        0,
        Xrga,
        Xrdi,
        [
            10.062196421355,
            15.051021431855,
            20.044846442355,
            25.043671452855,
            30.047496463355,
            35.056321473855,
            40.070146484355,
            45.088971494855,
            50.112796505355,
            55.141621515855,
            60.175446526355,
            65.214271536855,
            70.258096547355,
            75.306921557855,
            80.360746568355,
            85.419571578855,
        ],
    ),
    (
        0,
        Xrga,
        Gmdi,
        [
            9.786656805161,
            14.798106831036,
            19.804556856911,
            24.806006882786,
            29.802456908661,
            34.793906934536,
            39.780356960411,
            44.761806986286,
            49.738257012161,
            54.709707038036,
            59.676157063911,
            64.637607089786,
            69.594057115661,
            74.545507141536,
            79.491957167411,
            84.433407193286,
        ],
    ),
    (
        1,
        Xrdi,
        Gmdi,
        [
            5.037730000000,
            5.032730000000,
            5.027730000000,
            5.022730000000,
            5.017730000000,
            5.012730000000,
            3.224393147941,
            86.668845587963,
            11.141177372234,
            4.006961477861,
            4.987730000000,
            4.982730000000,
            4.977730000000,
            4.972730000000,
            4.967730000000,
            4.962730000000,
        ],
    ),
    (
        1,
        Xrdi,
        Xrga,
        [
            5.018775000000,
            5.016275000000,
            5.013775000000,
            5.011275000000,
            5.008775000000,
            5.006275000000,
            4.453467900927,
            89.138872050341,
            6.715378255643,
            4.713206614589,
            4.993775000000,
            4.991275000000,
            4.988775000000,
            4.986275000000,
            4.983775000000,
            4.981275000000,
        ],
    ),
    (
        1,
        Gmdi,
        Xrdi,
        [
            4.962730000000,
            4.967730000000,
            4.972730000000,
            4.977730000000,
            4.982730000000,
            4.002948681778,
            11.130031134470,
            86.582224037741,
            3.221173732011,
            5.007730000000,
            5.012730000000,
            5.017730000000,
            5.022730000000,
            5.027730000000,
            5.032730000000,
            5.037730000000,
        ],
    ),
    (
        1,
        Gmdi,
        Xrga,
        [
            4.981325000000,
            4.983825000000,
            4.986325000000,
            4.988825000000,
            4.991325000000,
            4.287989759326,
            9.344984326720,
            87.646686127974,
            3.688539346105,
            5.003825000000,
            5.006325000000,
            5.008825000000,
            5.011325000000,
            5.013825000000,
            5.016325000000,
            5.018825000000,
        ],
    ),
    (
        1,
        Xrga,
        Xrdi,
        [
            4.981275000000,
            4.983775000000,
            4.986275000000,
            4.988775000000,
            4.991275000000,
            4.710848254304,
            6.712019743679,
            89.094313976625,
            4.451242846892,
            5.003775000000,
            5.006275000000,
            5.008775000000,
            5.011275000000,
            5.013775000000,
            5.016275000000,
            5.018775000000,
        ],
    ),
    (
        1,
        Xrga,
        Gmdi,
        [
            5.018825000000,
            5.016325000000,
            5.013825000000,
            5.011325000000,
            5.008825000000,
            5.006325000000,
            3.690383127176,
            87.690519771944,
            9.349660255691,
            4.290136405314,
            4.993825000000,
            4.991325000000,
            4.988825000000,
            4.986325000000,
            4.983825000000,
            4.981325000000,
        ],
    ),
    (
        2,
        Xrdi,
        Gmdi,
        [
            30.117598516692,
            48.333054379830,
            70.033095737128,
            41.823426674000,
            59.275574690857,
            31.714698358414,
            48.092960760761,
            69.684861565160,
            41.615255885036,
            58.980244059821,
            31.556527569451,
            47.852867141692,
            69.336627393192,
            41.407085096073,
            58.684913428784,
            35.556737005044,
        ],
    ),
    (
        2,
        Xrdi,
        Xrga,
        [
            30.055827672810,
            49.594186371801,
            70.116020758541,
            40.534494746911,
            59.861619974357,
            30.481501451794,
            49.470603169196,
            69.941212303937,
            40.433386509120,
            59.712228107148,
            30.405393214003,
            49.347019966591,
            69.766403849333,
            40.332278271329,
            59.562836239939,
            31.618302824177,
        ],
    ),
    (
        2,
        Gmdi,
        Xrdi,
        [
            30.126913109989,
            51.645789029749,
            67.992974903927,
            40.751554318801,
            58.164246588342,
            30.278678938021,
            51.905695410680,
            68.334804114964,
            40.956223687765,
            58.456075799379,
            30.430444766053,
            52.165601791611,
            68.676633326000,
            41.160893056728,
            61.085943018584,
            23.617519152119,
        ],
    ),
    (
        2,
        Gmdi,
        Xrga,
        [
            30.115282460700,
            51.249587109545,
            68.667680003150,
            40.553056227590,
            58.753886004316,
            30.190852922527,
            51.378126903553,
            68.839820006066,
            40.654665965924,
            58.901026007232,
            30.266423384353,
            51.506666697560,
            69.011960008981,
            40.756275704258,
            60.716437602587,
            25.488360552386,
        ],
    ),
    (
        2,
        Xrga,
        Xrdi,
        [
            29.963981223429,
            50.402629954972,
            69.365771728671,
            40.152907013177,
            59.452778433555,
            30.039172768825,
            50.529046752367,
            69.539663490880,
            40.253515145968,
            59.601670195764,
            30.114364314221,
            50.655463549762,
            69.713555253089,
            40.354123278759,
            60.419271377090,
            28.308717889921,
        ],
    ),
    (
        2,
        Xrga,
        Gmdi,
        [
            30.009428729035,
            48.742709426035,
            69.964734338551,
            41.237189991018,
            59.460868191076,
            31.183395992185,
            48.621249220043,
            69.790304800377,
            41.134329993934,
            59.312477929410,
            31.105535995101,
            48.499789014050,
            69.615875262204,
            41.031469996850,
            59.164087667744,
            34.104231062636,
        ],
    ),
];

#[test]
fn conversions_match_argyll() {
    for (which, from, to, bands) in REFERENCE_XRGA {
        let converted = spectrum(which).convert_standard(from, to).percent();
        for (band, (got, want)) in converted.values().zip(bands).enumerate() {
            assert!(
                (got - want).abs() <= REFERENCE_LIMIT,
                "spectrum {which} {from}->{to} band {band}: {got} vs {want}"
            );
        }
    }
}

#[test]
fn same_standard_changes_nothing() {
    let s = spectrum(2);
    for standard in [Xrdi, Gmdi, Xrga] {
        assert_eq!(s.convert_standard(standard, standard), s);
    }
}

#[test]
fn round_trip_of_a_ramp_is_close_to_identity() {
    // Argyll's equations are inverses to about 3e-3 percent reflectance.
    for from in [Xrdi, Gmdi, Xrga] {
        for to in [Xrdi, Gmdi, Xrga] {
            let ramp = spectrum(0);
            let back = ramp.convert_standard(from, to).convert_standard(to, from);
            for (a, b) in back.percent().values().zip(ramp.percent().values()) {
                assert!((a - b).abs() <= 5.0e-3, "{from}->{to}: {a} vs {b}");
            }
        }
    }
}

#[test]
fn standard_names() {
    assert_eq!(Xrdi.to_string(), "XRDI");
    assert_eq!("xrga".parse(), Ok(Xrga));
    assert_eq!("Gmdi".parse(), Ok(Gmdi));
    assert_eq!("XRDI".parse(), Ok(Xrdi));
    let error = "XRG".parse::<CalibrationStandard>().unwrap_err();
    assert_eq!(error, UnknownCalibrationStandard("XRG".into()));
    assert!(error.to_string().contains("XRDI, XRGA or GMDI"));
    assert_eq!(CalibrationStandard::default(), CalibrationStandard::INSTRUMENT);
}

#[test]
fn lightness() {
    assert!((Xyz { x: 0.0, y: 100.0, z: 0.0 }.lightness() - 100.0).abs() < 1e-9);
    assert!((Xyz { x: 0.0, y: 0.5, z: 0.0 }.lightness() - 903.3 * 0.005).abs() < 1e-9);
}

#[test]
fn the_cubic_is_the_lagrange_cubic_through_the_four_bands_around_it() {
    // An uneven spectrum, so every weight matters.
    let values = PerBand::from_fn(|band| {
        let i = band.index() as f64;
        0.2 + 0.05 * i - 0.004 * i * i + 0.03 * (i * 1.7).sin()
    });
    // The general Lagrange form through the window of the four bands around `nm`, held to
    // the first and last windows.
    let general = |nm: f64| {
        let first = band_index((nm - 400.0) / 20.0).clamp(1, 13) - 1;
        let x = |j: usize| 400.0 + 20.0 * (first + j) as f64;
        let y = |j: usize| values[Band::from_index(first + j).unwrap()];
        (0..4)
            .map(|j| {
                let weight: f64 =
                    (0..4).filter(|&k| k != j).map(|k| (nm - x(k)) / (x(j) - x(k))).product();
                y(j) * weight
            })
            .sum::<f64>()
    };
    for tenth in 3800..=7200 {
        let nm = f64::from(tenth) / 10.0;
        let cubic = lagrange_cubic(&values, Nanometres::new(nm));
        assert!((cubic - general(nm)).abs() < 1e-12, "{nm} nm: {cubic} vs {}", general(nm));
    }
    // At a band it is that band's value.
    for band in Band::ALL {
        let at = lagrange_cubic(&values, Nanometres::from(band));
        assert!((at - values[band]).abs() < 1e-15, "{band}");
    }
}

#[test]
fn the_linear_srgb_green_estimates_540_nm() {
    // D50 white keeps its Y; a pink (the i1 target's G1, nominal XYZ 41.01 28.98 32.18)
    // has far less green than Y; a saturated red none at all.
    let white = Xyz { x: 96.42, y: 100.0, z: 82.49 }.linear_srgb_green();
    assert!((white - 100.0).abs() < 0.1, "{white}");
    let pink = Xyz { x: 41.01, y: 28.98, z: 32.18 }.linear_srgb_green();
    assert!((pink - 16.47).abs() < 0.01, "{pink}");
    assert_eq!(Xyz { x: 40.0, y: 20.0, z: 2.0 }.linear_srgb_green(), 0.0);
}
