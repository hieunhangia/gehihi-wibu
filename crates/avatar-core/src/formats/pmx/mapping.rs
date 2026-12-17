use std::collections::HashMap;

use crate::formats::pmx::parser::{PmxBone, PmxMorph, PmxMorphKind};
use crate::humanoid::{ExpressionKey, HumanoidBone};

/// Normalizes a PMX bone or morph name by trimming whitespace, converting
/// full-width ASCII digits/letters/spaces to half-width, lowercasing ASCII,
/// and collapsing consecutive spaces.
pub fn normalize_pmx_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;

    for ch in raw.trim().chars() {
        let mapped = match ch {
            '\u{FF10}'..='\u{FF19}' => char::from_u32(ch as u32 - 0xFF10 + '0' as u32).unwrap_or(ch),
            '\u{FF21}'..='\u{FF3A}' => {
                char::from_u32(ch as u32 - 0xFF21 + 'A' as u32)
                    .unwrap_or(ch)
                    .to_ascii_lowercase()
            }
            '\u{FF41}'..='\u{FF5A}' => char::from_u32(ch as u32 - 0xFF41 + 'a' as u32).unwrap_or(ch),
            '\u{3000}' => ' ',
            '\u{FF3F}' => '_',
            c if c.is_ascii_uppercase() => c.to_ascii_lowercase(),
            c if c.is_whitespace() => ' ',
            c => c,
        };

        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }

    out.trim().to_string()
}

/// Normalizes an English identifier by collapsing runs of spaces, underscores,
/// dots, and hyphens into single spaces.
fn normalize_en_spaced(norm: &str) -> String {
    let mut out = String::with_capacity(norm.len());
    let mut prev_space = false;
    for ch in norm.chars() {
        if matches!(ch, ' ' | '_' | '.' | '-') {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

fn split_en_side(spaced: &str) -> Option<(Side, &str)> {
    let pairs = [
        ("left ", Side::Left),
        ("l ", Side::Left),
        ("right ", Side::Right),
        ("r ", Side::Right),
    ];
    for (prefix, side) in pairs {
        if let Some(rest) = spaced.strip_prefix(prefix) {
            return Some((side, rest.trim()));
        }
    }
    let suffixes = [
        (" left", Side::Left),
        (" l", Side::Left),
        (" right", Side::Right),
        (" r", Side::Right),
    ];
    for (suffix, side) in suffixes {
        if let Some(rest) = spaced.strip_suffix(suffix) {
            return Some((side, rest.trim()));
        }
    }
    if !spaced.contains(' ') {
        if let Some(rest) = spaced.strip_prefix("left")
            && !rest.is_empty()
        {
            return Some((Side::Left, rest));
        }
        if let Some(rest) = spaced.strip_prefix("right")
            && !rest.is_empty()
        {
            return Some((Side::Right, rest));
        }
    }
    None
}

fn match_hips_rank(norm: &str) -> Option<u8> {
    let en = normalize_en_spaced(norm);
    match norm {
        "腰" => Some(0),
        "グルーブ" => Some(1),
        "センター" => Some(2),
        "下半身" => Some(4),
        _ => match en.as_str() {
            "waist" => Some(0),
            "groove" => Some(1),
            "center" => Some(2),
            "hips" => Some(3),
            "lower body" | "lowerbody" => Some(4),
            _ => None,
        },
    }
}

fn match_jp_sided_bone(side: Side, rest: &str) -> Option<HumanoidBone> {
    match (side, rest) {
        (Side::Left, "目") => Some(HumanoidBone::LeftEye),
        (Side::Right, "目") => Some(HumanoidBone::RightEye),
        (Side::Left, "肩") => Some(HumanoidBone::LeftShoulder),
        (Side::Right, "肩") => Some(HumanoidBone::RightShoulder),
        (Side::Left, "腕") => Some(HumanoidBone::LeftUpperArm),
        (Side::Right, "腕") => Some(HumanoidBone::RightUpperArm),
        (Side::Left, "ひじ" | "肘") => Some(HumanoidBone::LeftLowerArm),
        (Side::Right, "ひじ" | "肘") => Some(HumanoidBone::RightLowerArm),
        (Side::Left, "手首") => Some(HumanoidBone::LeftHand),
        (Side::Right, "手首") => Some(HumanoidBone::RightHand),
        (Side::Left, "足") => Some(HumanoidBone::LeftUpperLeg),
        (Side::Right, "足") => Some(HumanoidBone::RightUpperLeg),
        (Side::Left, "ひざ" | "膝") => Some(HumanoidBone::LeftLowerLeg),
        (Side::Right, "ひざ" | "膝") => Some(HumanoidBone::RightLowerLeg),
        (Side::Left, "足首") => Some(HumanoidBone::LeftFoot),
        (Side::Right, "足首") => Some(HumanoidBone::RightFoot),
        (Side::Left, "つま先" | "足先ex") => Some(HumanoidBone::LeftToes),
        (Side::Right, "つま先" | "足先ex") => Some(HumanoidBone::RightToes),

        (Side::Left, "親指0") => Some(HumanoidBone::LeftThumbMetacarpal),
        (Side::Left, "親指1") => Some(HumanoidBone::LeftThumbProximal),
        (Side::Left, "親指2") => Some(HumanoidBone::LeftThumbDistal),
        (Side::Right, "親指0") => Some(HumanoidBone::RightThumbMetacarpal),
        (Side::Right, "親指1") => Some(HumanoidBone::RightThumbProximal),
        (Side::Right, "親指2") => Some(HumanoidBone::RightThumbDistal),

        (Side::Left, "人指1" | "人差指1" | "人差し指1") => Some(HumanoidBone::LeftIndexProximal),
        (Side::Left, "人指2" | "人差指2" | "人差し指2") => {
            Some(HumanoidBone::LeftIndexIntermediate)
        }
        (Side::Left, "人指3" | "人差指3" | "人差し指3") => Some(HumanoidBone::LeftIndexDistal),
        (Side::Right, "人指1" | "人差指1" | "人差し指1") => Some(HumanoidBone::RightIndexProximal),
        (Side::Right, "人指2" | "人差指2" | "人差し指2") => {
            Some(HumanoidBone::RightIndexIntermediate)
        }
        (Side::Right, "人指3" | "人差指3" | "人差し指3") => Some(HumanoidBone::RightIndexDistal),

        (Side::Left, "中指1") => Some(HumanoidBone::LeftMiddleProximal),
        (Side::Left, "中指2") => Some(HumanoidBone::LeftMiddleIntermediate),
        (Side::Left, "中指3") => Some(HumanoidBone::LeftMiddleDistal),
        (Side::Right, "中指1") => Some(HumanoidBone::RightMiddleProximal),
        (Side::Right, "中指2") => Some(HumanoidBone::RightMiddleIntermediate),
        (Side::Right, "中指3") => Some(HumanoidBone::RightMiddleDistal),

        (Side::Left, "薬指1") => Some(HumanoidBone::LeftRingProximal),
        (Side::Left, "薬指2") => Some(HumanoidBone::LeftRingIntermediate),
        (Side::Left, "薬指3") => Some(HumanoidBone::LeftRingDistal),
        (Side::Right, "薬指1") => Some(HumanoidBone::RightRingProximal),
        (Side::Right, "薬指2") => Some(HumanoidBone::RightRingIntermediate),
        (Side::Right, "薬指3") => Some(HumanoidBone::RightRingDistal),

        (Side::Left, "小指1") => Some(HumanoidBone::LeftLittleProximal),
        (Side::Left, "小指2") => Some(HumanoidBone::LeftLittleIntermediate),
        (Side::Left, "小指3") => Some(HumanoidBone::LeftLittleDistal),
        (Side::Right, "小指1") => Some(HumanoidBone::RightLittleProximal),
        (Side::Right, "小指2") => Some(HumanoidBone::RightLittleIntermediate),
        (Side::Right, "小指3") => Some(HumanoidBone::RightLittleDistal),

        _ => None,
    }
}

fn match_en_sided_bone(side: Side, base: &str) -> Option<HumanoidBone> {
    let is_left = side == Side::Left;
    match base {
        "eye" => Some(if is_left {
            HumanoidBone::LeftEye
        } else {
            HumanoidBone::RightEye
        }),
        "shoulder" => Some(if is_left {
            HumanoidBone::LeftShoulder
        } else {
            HumanoidBone::RightShoulder
        }),
        "arm" | "upperarm" | "upper arm" => Some(if is_left {
            HumanoidBone::LeftUpperArm
        } else {
            HumanoidBone::RightUpperArm
        }),
        "elbow" | "lowerarm" | "lower arm" | "forearm" => Some(if is_left {
            HumanoidBone::LeftLowerArm
        } else {
            HumanoidBone::RightLowerArm
        }),
        "wrist" | "hand" => Some(if is_left {
            HumanoidBone::LeftHand
        } else {
            HumanoidBone::RightHand
        }),
        "leg" | "upperleg" | "upper leg" => Some(if is_left {
            HumanoidBone::LeftUpperLeg
        } else {
            HumanoidBone::RightUpperLeg
        }),
        "knee" | "lowerleg" | "lower leg" => Some(if is_left {
            HumanoidBone::LeftLowerLeg
        } else {
            HumanoidBone::RightLowerLeg
        }),
        "ankle" | "foot" => Some(if is_left {
            HumanoidBone::LeftFoot
        } else {
            HumanoidBone::RightFoot
        }),
        "toe" | "toes" => Some(if is_left {
            HumanoidBone::LeftToes
        } else {
            HumanoidBone::RightToes
        }),
        "thumb0" | "thumb 0" => Some(if is_left {
            HumanoidBone::LeftThumbMetacarpal
        } else {
            HumanoidBone::RightThumbMetacarpal
        }),
        "thumb1" | "thumb 1" => Some(if is_left {
            HumanoidBone::LeftThumbProximal
        } else {
            HumanoidBone::RightThumbProximal
        }),
        "thumb2" | "thumb 2" => Some(if is_left {
            HumanoidBone::LeftThumbDistal
        } else {
            HumanoidBone::RightThumbDistal
        }),
        "index1" | "index 1" | "indexfinger1" | "index finger 1" | "fore1" | "fore 1" => {
            Some(if is_left {
                HumanoidBone::LeftIndexProximal
            } else {
                HumanoidBone::RightIndexProximal
            })
        }
        "index2" | "index 2" | "indexfinger2" | "index finger 2" | "fore2" | "fore 2" => {
            Some(if is_left {
                HumanoidBone::LeftIndexIntermediate
            } else {
                HumanoidBone::RightIndexIntermediate
            })
        }
        "index3" | "index 3" | "indexfinger3" | "index finger 3" | "fore3" | "fore 3" => {
            Some(if is_left {
                HumanoidBone::LeftIndexDistal
            } else {
                HumanoidBone::RightIndexDistal
            })
        }
        "middle1" | "middle 1" | "middlefinger1" | "middle finger 1" => Some(if is_left {
            HumanoidBone::LeftMiddleProximal
        } else {
            HumanoidBone::RightMiddleProximal
        }),
        "middle2" | "middle 2" | "middlefinger2" | "middle finger 2" => Some(if is_left {
            HumanoidBone::LeftMiddleIntermediate
        } else {
            HumanoidBone::RightMiddleIntermediate
        }),
        "middle3" | "middle 3" | "middlefinger3" | "middle finger 3" => Some(if is_left {
            HumanoidBone::LeftMiddleDistal
        } else {
            HumanoidBone::RightMiddleDistal
        }),
        "ring1" | "ring 1" | "ringfinger1" | "ring finger 1" => Some(if is_left {
            HumanoidBone::LeftRingProximal
        } else {
            HumanoidBone::RightRingProximal
        }),
        "ring2" | "ring 2" | "ringfinger2" | "ring finger 2" => Some(if is_left {
            HumanoidBone::LeftRingIntermediate
        } else {
            HumanoidBone::RightRingIntermediate
        }),
        "ring3" | "ring 3" | "ringfinger3" | "ring finger 3" => Some(if is_left {
            HumanoidBone::LeftRingDistal
        } else {
            HumanoidBone::RightRingDistal
        }),
        "little1" | "little 1" | "littlefinger1" | "little finger 1" | "pinky1" | "pinky 1" => {
            Some(if is_left {
                HumanoidBone::LeftLittleProximal
            } else {
                HumanoidBone::RightLittleProximal
            })
        }
        "little2" | "little 2" | "littlefinger2" | "little finger 2" | "pinky2" | "pinky 2" => {
            Some(if is_left {
                HumanoidBone::LeftLittleIntermediate
            } else {
                HumanoidBone::RightLittleIntermediate
            })
        }
        "little3" | "little 3" | "littlefinger3" | "little finger 3" | "pinky3" | "pinky 3" => {
            Some(if is_left {
                HumanoidBone::LeftLittleDistal
            } else {
                HumanoidBone::RightLittleDistal
            })
        }
        _ => None,
    }
}

fn match_non_hips_mmd_bone(norm: &str) -> Option<HumanoidBone> {
    match norm {
        "上半身" => return Some(HumanoidBone::Spine),
        "上半身2" => return Some(HumanoidBone::Chest),
        "上半身3" => return Some(HumanoidBone::UpperChest),
        "首" => return Some(HumanoidBone::Neck),
        "頭" => return Some(HumanoidBone::Head),
        "あご" | "顎" => return Some(HumanoidBone::Jaw),
        _ => {}
    }

    if let Some(rest) = norm.strip_prefix('左')
        && let Some(bone) = match_jp_sided_bone(Side::Left, rest)
    {
        return Some(bone);
    }
    if let Some(rest) = norm.strip_prefix('右')
        && let Some(bone) = match_jp_sided_bone(Side::Right, rest)
    {
        return Some(bone);
    }

    let en = normalize_en_spaced(norm);
    match en.as_str() {
        "upper body" | "upperbody" | "spine" => return Some(HumanoidBone::Spine),
        "upper body2" | "upper body 2" | "upperbody2" | "chest" => {
            return Some(HumanoidBone::Chest);
        }
        "upper body3" | "upper body 3" | "upperbody3" | "upperchest" | "upper chest" => {
            return Some(HumanoidBone::UpperChest);
        }
        "neck" => return Some(HumanoidBone::Neck),
        "head" => return Some(HumanoidBone::Head),
        "jaw" => return Some(HumanoidBone::Jaw),
        _ => {}
    }

    if let Some((side, base)) = split_en_side(&en) {
        return match_en_sided_bone(side, base);
    }

    None
}

/// Maps PMX bones to canonical [`HumanoidBone`] indices using JP & EN MMD names
/// and VRM fallback names, enforcing strict `Hips` hierarchy priority.
pub fn map_pmx_bones_to_humanoid(bones: &[PmxBone]) -> HashMap<HumanoidBone, usize> {
    let mut best: HashMap<HumanoidBone, (u8, usize)> = HashMap::new();

    let mut record = |bone: HumanoidBone, priority: u8, idx: usize| {
        match best.get(&bone) {
            Some(&(prev_prio, _)) if prev_prio <= priority => {}
            _ => {
                best.insert(bone, (priority, idx));
            }
        }
    };

    for (idx, bone) in bones.iter().enumerate() {
        let local_norm = normalize_pmx_name(&bone.name_local);
        let univ_norm = normalize_pmx_name(&bone.name_universal);

        // Hips priority: 腰/waist (0) > グルーブ/groove (1) > センター/center (2) > hips (3) > 下半身/lower body (4).
        // Within the same rank, local takes priority over universal (rank * 2 + 0/1).
        if let Some(rank) = match_hips_rank(&local_norm) {
            record(HumanoidBone::Hips, rank * 2, idx);
        }
        if let Some(rank) = match_hips_rank(&univ_norm) {
            record(HumanoidBone::Hips, rank * 2 + 1, idx);
        }

        // Other humanoid bones: local MMD (0) > universal MMD (1) > universal VRM (2) > local VRM (3).
        if let Some(hb) = match_non_hips_mmd_bone(&local_norm) {
            record(hb, 0, idx);
        } else if let Some(hb) = match_non_hips_mmd_bone(&univ_norm) {
            record(hb, 1, idx);
        } else if let Some(hb) = HumanoidBone::from_vrm0_name(&univ_norm)
            && hb != HumanoidBone::Hips
        {
            record(hb, 2, idx);
        } else if let Some(hb) = HumanoidBone::from_vrm0_name(&local_norm)
            && hb != HumanoidBone::Hips
        {
            record(hb, 3, idx);
        }
    }

    best.into_iter().map(|(k, (_, idx))| (k, idx)).collect()
}

const MORPH_ALIAS_TABLE: &[(ExpressionKey, &[&str])] = &[
    (ExpressionKey::Aa, &["あ", "aa", "a", "あ2", "あ大"]),
    (ExpressionKey::Ih, &["い", "ih", "i", "い2"]),
    (ExpressionKey::Ou, &["う", "ou", "u", "う2"]),
    (ExpressionKey::Ee, &["え", "ee", "e", "え2"]),
    (ExpressionKey::Oh, &["お", "oh", "o", "お2"]),
    (ExpressionKey::Blink, &["まばたき", "blink"]),
    (
        ExpressionKey::BlinkLeft,
        &[
            "ウィンク",
            "ウインク",
            "ウィンク2",
            "ウインク2",
            "blinkleft",
            "blink_l",
            "wink",
            "wink left",
            "wink_l",
        ],
    ),
    (
        ExpressionKey::BlinkRight,
        &[
            "ウィンク右",
            "ウインク右",
            "ウィンク2右",
            "ウインク2右",
            "blinkright",
            "blink_r",
            "wink right",
            "wink_r",
        ],
    ),
    (
        ExpressionKey::Happy,
        &["笑い", "にこり", "にっこり", "笑顔", "喜び", "happy", "joy", "smile"],
    ),
    (ExpressionKey::Angry, &["怒り", "怒る", "angry"]),
    (
        ExpressionKey::Sad,
        &["困る", "悲しい", "悲しみ", "哀", "sad", "sorrow", "troubled"],
    ),
    (
        ExpressionKey::Relaxed,
        &["なごみ", "和み", "リラックス", "relaxed", "fun"],
    ),
    (
        ExpressionKey::Surprised,
        &["びっくり", "驚き", "驚く", "surprised", "surprise"],
    ),
];

/// Maps PMX vertex, group, and flip morphs to canonical [`ExpressionKey`]
/// indices by alias priority across local and universal names.
pub fn map_pmx_morphs_to_expressions(morphs: &[PmxMorph]) -> HashMap<ExpressionKey, usize> {
    let mut best: HashMap<ExpressionKey, (usize, u8, usize)> = HashMap::new();

    for (morph_idx, morph) in morphs.iter().enumerate() {
        if !matches!(
            morph.kind,
            PmxMorphKind::Vertex(_) | PmxMorphKind::Group(_) | PmxMorphKind::Flip(_)
        ) {
            continue;
        }

        let local_norm = normalize_pmx_name(&morph.name_local);
        let univ_norm = normalize_pmx_name(&morph.name_universal);

        for &(key, aliases) in MORPH_ALIAS_TABLE {
            for (alias_rank, &alias) in aliases.iter().enumerate() {
                let source_tier = if local_norm == alias {
                    Some(0u8)
                } else if univ_norm == alias {
                    Some(1u8)
                } else {
                    None
                };

                if let Some(tier) = source_tier {
                    let candidate = (alias_rank, tier, morph_idx);
                    match best.get(&key) {
                        Some(&existing) if existing <= candidate => {}
                        _ => {
                            best.insert(key, candidate);
                        }
                    }
                }
            }
        }
    }

    best.into_iter().map(|(k, (_, _, idx))| (k, idx)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::pmx::parser::{PmxBoneFlags, PmxBoneTail};

    fn make_bone(local: &str, universal: &str) -> PmxBone {
        PmxBone {
            name_local: local.to_string(),
            name_universal: universal.to_string(),
            position: [0.0; 3],
            parent_index: None,
            layer: 0,
            flags: PmxBoneFlags(0),
            tail: PmxBoneTail::Offset([0.0; 3]),
            inherit: None,
            fixed_axis: None,
            local_axes: None,
            external_parent_key: None,
            ik: None,
        }
    }

    fn make_morph(local: &str, universal: &str, kind: PmxMorphKind) -> PmxMorph {
        PmxMorph {
            name_local: local.to_string(),
            name_universal: universal.to_string(),
            panel: 0,
            kind,
        }
    }

    #[test]
    fn hips_priority_prefers_waist_over_groove_center_hips_and_lower_body() {
        let bones_all = vec![
            make_bone("下半身", "lower body"),
            make_bone("センター", "center"),
            make_bone("グルーブ", "groove"),
            make_bone("hips", "hips"),
            make_bone("腰", "waist"),
        ];
        assert_eq!(
            map_pmx_bones_to_humanoid(&bones_all).get(&HumanoidBone::Hips),
            Some(&4)
        );

        let bones_no_waist = vec![
            make_bone("下半身", ""),
            make_bone("センター", ""),
            make_bone("グルーブ", ""),
        ];
        assert_eq!(
            map_pmx_bones_to_humanoid(&bones_no_waist).get(&HumanoidBone::Hips),
            Some(&2)
        );

        let bones_center_only = vec![make_bone("下半身", ""), make_bone("", "center")];
        assert_eq!(
            map_pmx_bones_to_humanoid(&bones_center_only).get(&HumanoidBone::Hips),
            Some(&1)
        );

        let bones_lower_fallback = vec![make_bone("下半身", "lower body")];
        assert_eq!(
            map_pmx_bones_to_humanoid(&bones_lower_fallback).get(&HumanoidBone::Hips),
            Some(&0)
        );
    }

    #[test]
    fn rejects_twist_ik_dummy_and_both_eyes_from_clobbering_primary_bones() {
        let bones = vec![
            make_bone("両目", "eyes"),
            make_bone("左腕捩", "arm twist_L"),
            make_bone("左足ＩＫ", "leg IK_L"),
            make_bone("左足先", "toe tip_L"),
            make_bone("左足D", "legD_L"),
            make_bone("左ひざD", "kneeD_L"),
            make_bone("左足首D", "ankleD_L"),
            make_bone("左目", "eye_L"),
            make_bone("左腕", "arm_L"),
            make_bone("左足", "leg_L"),
            make_bone("左ひざ", "knee_L"),
            make_bone("左足首", "ankle_L"),
        ];
        let map = map_pmx_bones_to_humanoid(&bones);
        assert_eq!(map.get(&HumanoidBone::LeftEye), Some(&7));
        assert_eq!(map.get(&HumanoidBone::LeftUpperArm), Some(&8));
        assert_eq!(map.get(&HumanoidBone::LeftUpperLeg), Some(&9));
        assert_eq!(map.get(&HumanoidBone::LeftLowerLeg), Some(&10));
        assert_eq!(map.get(&HumanoidBone::LeftFoot), Some(&11));

        // Only distractors present -> nothing should map falsely
        let distractors = &bones[..7];
        assert!(map_pmx_bones_to_humanoid(distractors).is_empty());
    }

    #[test]
    fn maps_all_55_jp_bones_including_full_width_digits_and_fingers() {
        let jp_bones: Vec<(&str, HumanoidBone)> = vec![
            ("腰", HumanoidBone::Hips),
            ("上半身", HumanoidBone::Spine),
            ("上半身２", HumanoidBone::Chest),
            ("上半身３", HumanoidBone::UpperChest),
            ("首", HumanoidBone::Neck),
            ("頭", HumanoidBone::Head),
            ("左目", HumanoidBone::LeftEye),
            ("右目", HumanoidBone::RightEye),
            ("顎", HumanoidBone::Jaw),
            ("左肩", HumanoidBone::LeftShoulder),
            ("右肩", HumanoidBone::RightShoulder),
            ("左腕", HumanoidBone::LeftUpperArm),
            ("右腕", HumanoidBone::RightUpperArm),
            ("左ひじ", HumanoidBone::LeftLowerArm),
            ("右肘", HumanoidBone::RightLowerArm),
            ("左手首", HumanoidBone::LeftHand),
            ("右手首", HumanoidBone::RightHand),
            ("左足", HumanoidBone::LeftUpperLeg),
            ("右足", HumanoidBone::RightUpperLeg),
            ("左ひざ", HumanoidBone::LeftLowerLeg),
            ("右膝", HumanoidBone::RightLowerLeg),
            ("左足首", HumanoidBone::LeftFoot),
            ("右足首", HumanoidBone::RightFoot),
            ("左つま先", HumanoidBone::LeftToes),
            ("右足先ＥＸ", HumanoidBone::RightToes),
            ("左親指０", HumanoidBone::LeftThumbMetacarpal),
            ("左親指１", HumanoidBone::LeftThumbProximal),
            ("左親指２", HumanoidBone::LeftThumbDistal),
            ("左人指１", HumanoidBone::LeftIndexProximal),
            ("左人差指２", HumanoidBone::LeftIndexIntermediate),
            ("左人指3", HumanoidBone::LeftIndexDistal),
            ("左中指１", HumanoidBone::LeftMiddleProximal),
            ("左中指２", HumanoidBone::LeftMiddleIntermediate),
            ("左中指３", HumanoidBone::LeftMiddleDistal),
            ("左薬指１", HumanoidBone::LeftRingProximal),
            ("左薬指２", HumanoidBone::LeftRingIntermediate),
            ("左薬指３", HumanoidBone::LeftRingDistal),
            ("左小指１", HumanoidBone::LeftLittleProximal),
            ("左小指２", HumanoidBone::LeftLittleIntermediate),
            ("左小指３", HumanoidBone::LeftLittleDistal),
            ("右親指0", HumanoidBone::RightThumbMetacarpal),
            ("右親指1", HumanoidBone::RightThumbProximal),
            ("右親指2", HumanoidBone::RightThumbDistal),
            ("右人差指1", HumanoidBone::RightIndexProximal),
            ("右人指2", HumanoidBone::RightIndexIntermediate),
            ("右人差指3", HumanoidBone::RightIndexDistal),
            ("右中指1", HumanoidBone::RightMiddleProximal),
            ("右中指2", HumanoidBone::RightMiddleIntermediate),
            ("右中指3", HumanoidBone::RightMiddleDistal),
            ("右薬指1", HumanoidBone::RightRingProximal),
            ("右薬指2", HumanoidBone::RightRingIntermediate),
            ("右薬指3", HumanoidBone::RightRingDistal),
            ("右小指1", HumanoidBone::RightLittleProximal),
            ("右小指2", HumanoidBone::RightLittleIntermediate),
            ("右小指3", HumanoidBone::RightLittleDistal),
        ];

        assert_eq!(jp_bones.len(), HumanoidBone::COUNT);
        let pmx_bones: Vec<PmxBone> = jp_bones.iter().map(|(n, _)| make_bone(n, "")).collect();
        let map = map_pmx_bones_to_humanoid(&pmx_bones);
        assert_eq!(map.len(), HumanoidBone::COUNT);
        for (idx, &(_, expected)) in jp_bones.iter().enumerate() {
            assert_eq!(map.get(&expected), Some(&idx), "mismatch at {expected:?}");
        }
    }

    #[test]
    fn maps_english_universal_and_vrm_fallback_bones() {
        let en_bones = vec![
            make_bone("", "waist"),
            make_bone("", "upper body"),
            make_bone("", "upper  body__2"),
            make_bone("", "upper body 3"),
            make_bone("", "neck"),
            make_bone("", "head"),
            make_bone("", "eye_L"),
            make_bone("", "Right Eye"),
            make_bone("", "jaw"),
            make_bone("", "shoulder_L"),
            make_bone("", "right shoulder"),
            make_bone("", "arm_L"),
            make_bone("", "rightUpperArm"),
            make_bone("", "elbow_L"),
            make_bone("", "lowerArm_R"),
            make_bone("", "wrist_L"),
            make_bone("", "hand_R"),
            make_bone("", "leg_L"),
            make_bone("", "right upperLeg"),
            make_bone("", "knee_L"),
            make_bone("", "right lowerLeg"),
            make_bone("", "ankle_L"),
            make_bone("", "foot_R"),
            make_bone("", "toe_L"),
            make_bone("", "toes_R"),
            make_bone("", "thumb0_L"),
            make_bone("", "left thumb1"),
            make_bone("", "left thumb 2"),
            make_bone("", "index1_L"),
            make_bone("", "leftIndexIntermediate"),
            make_bone("", "rightThumbProximal"), // VRM0 fallback -> RightThumbMetacarpal
            make_bone("", "rightThumbIntermediate"), // VRM0 fallback -> RightThumbProximal
        ];

        let map = map_pmx_bones_to_humanoid(&en_bones);
        assert_eq!(map.get(&HumanoidBone::Hips), Some(&0));
        assert_eq!(map.get(&HumanoidBone::Spine), Some(&1));
        assert_eq!(map.get(&HumanoidBone::Chest), Some(&2));
        assert_eq!(map.get(&HumanoidBone::UpperChest), Some(&3));
        assert_eq!(map.get(&HumanoidBone::LeftEye), Some(&6));
        assert_eq!(map.get(&HumanoidBone::RightEye), Some(&7));
        assert_eq!(map.get(&HumanoidBone::Jaw), Some(&8));
        assert_eq!(map.get(&HumanoidBone::LeftUpperArm), Some(&11));
        assert_eq!(map.get(&HumanoidBone::RightUpperArm), Some(&12));
        assert_eq!(map.get(&HumanoidBone::LeftLowerArm), Some(&13));
        assert_eq!(map.get(&HumanoidBone::RightLowerArm), Some(&14));
        assert_eq!(map.get(&HumanoidBone::LeftHand), Some(&15));
        assert_eq!(map.get(&HumanoidBone::RightHand), Some(&16));
        assert_eq!(map.get(&HumanoidBone::LeftUpperLeg), Some(&17));
        assert_eq!(map.get(&HumanoidBone::RightUpperLeg), Some(&18));
        assert_eq!(map.get(&HumanoidBone::LeftLowerLeg), Some(&19));
        assert_eq!(map.get(&HumanoidBone::RightLowerLeg), Some(&20));
        assert_eq!(map.get(&HumanoidBone::LeftFoot), Some(&21));
        assert_eq!(map.get(&HumanoidBone::RightFoot), Some(&22));
        assert_eq!(map.get(&HumanoidBone::LeftToes), Some(&23));
        assert_eq!(map.get(&HumanoidBone::RightToes), Some(&24));
        assert_eq!(map.get(&HumanoidBone::LeftThumbMetacarpal), Some(&25));
        assert_eq!(map.get(&HumanoidBone::LeftThumbProximal), Some(&26));
        assert_eq!(map.get(&HumanoidBone::LeftThumbDistal), Some(&27));
        assert_eq!(map.get(&HumanoidBone::LeftIndexProximal), Some(&28));
        assert_eq!(map.get(&HumanoidBone::LeftIndexIntermediate), Some(&29));
        assert_eq!(map.get(&HumanoidBone::RightThumbMetacarpal), Some(&30));
        assert_eq!(map.get(&HumanoidBone::RightThumbProximal), Some(&31));
    }

    #[test]
    fn maps_jp_and_en_morphs_with_priority_and_filters_non_vertex_group_flip() {
        let morphs = vec![
            // Ignored bone/uv/material morphs even if named "あ" or "笑い"
            make_morph("あ", "a", PmxMorphKind::Bone { count: 1 }),
            make_morph("笑い", "happy", PmxMorphKind::Material { count: 1 }),
            // Lower-priority alias comes before higher-priority alias
            make_morph("あ２", "a2", PmxMorphKind::Vertex(Vec::new())),
            make_morph("あ", "a", PmxMorphKind::Vertex(Vec::new())),
            make_morph("い", "i", PmxMorphKind::Vertex(Vec::new())),
            make_morph("う", "u", PmxMorphKind::Group(Vec::new())),
            make_morph("え", "e", PmxMorphKind::Flip(Vec::new())),
            make_morph("お", "o", PmxMorphKind::Vertex(Vec::new())),
            make_morph("まばたき", "blink", PmxMorphKind::Vertex(Vec::new())),
            make_morph("ウインク2", "wink_l", PmxMorphKind::Vertex(Vec::new())),
            make_morph("ウィンク", "blinkLeft", PmxMorphKind::Vertex(Vec::new())),
            make_morph("ウィンク右", "blink_r", PmxMorphKind::Vertex(Vec::new())),
            make_morph("にっこり", "smile", PmxMorphKind::Group(Vec::new())),
            make_morph("笑い", "happy", PmxMorphKind::Group(Vec::new())),
            make_morph("", "ANGRY", PmxMorphKind::Vertex(Vec::new())),
            make_morph("困る", "troubled", PmxMorphKind::Vertex(Vec::new())),
            make_morph("なごみ", "relaxed", PmxMorphKind::Vertex(Vec::new())),
            make_morph("びっくり", "surprise", PmxMorphKind::Vertex(Vec::new())),
        ];

        let map = map_pmx_morphs_to_expressions(&morphs);
        assert_eq!(map.get(&ExpressionKey::Aa), Some(&3));
        assert_eq!(map.get(&ExpressionKey::Ih), Some(&4));
        assert_eq!(map.get(&ExpressionKey::Ou), Some(&5));
        assert_eq!(map.get(&ExpressionKey::Ee), Some(&6));
        assert_eq!(map.get(&ExpressionKey::Oh), Some(&7));
        assert_eq!(map.get(&ExpressionKey::Blink), Some(&8));
        assert_eq!(map.get(&ExpressionKey::BlinkLeft), Some(&10));
        assert_eq!(map.get(&ExpressionKey::BlinkRight), Some(&11));
        assert_eq!(map.get(&ExpressionKey::Happy), Some(&13));
        assert_eq!(map.get(&ExpressionKey::Angry), Some(&14));
        assert_eq!(map.get(&ExpressionKey::Sad), Some(&15));
        assert_eq!(map.get(&ExpressionKey::Relaxed), Some(&16));
        assert_eq!(map.get(&ExpressionKey::Surprised), Some(&17));
    }
}
