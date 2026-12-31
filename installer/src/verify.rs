//! Post-write partition checks (pure logic).

use crate::gpt::Partition;

/// Checks that the kernel created one partition per expected GPT entry, with
/// the expected numbers and (when the kernel exposes `PARTNAME`) the expected
/// names. `actual` comes from `sysfs_partition_names`.
pub fn check_partition_presence(
    expected: &[Partition],
    actual: &[(u32, bool, Option<String>)],
) -> Result<(), String> {
    if expected.is_empty() {
        return Err("expected partition list is empty".to_string());
    }
    if actual.len() != expected.len() {
        return Err(format!(
            "kernel reports {} partitions, the image has {}",
            actual.len(),
            expected.len()
        ));
    }
    for (exp, (num, exists, name)) in expected.iter().zip(actual.iter()) {
        if *num != exp.number || !*exists {
            return Err(format!(
                "expected partition #{} ({}) is missing from /sys/class/block",
                exp.number, exp.name
            ));
        }
        if let Some(actual_name) = name {
            if !actual_name.is_empty() && !actual_name.eq_ignore_ascii_case(&exp.name) {
                return Err(format!(
                    "partition #{} is named {:?} in sysfs, expected {:?}",
                    exp.number, actual_name, exp.name
                ));
            }
        }
    }
    Ok(())
}

/// Compares the GPT read back from the target with the GPT of the image.
pub fn check_gpt_layout(expected: &[Partition], on_disk: &[Partition]) -> Result<(), String> {
    if expected.len() != on_disk.len() {
        return Err(format!(
            "GPT on disk has {} partitions, the image has {}",
            on_disk.len(),
            expected.len()
        ));
    }
    for (e, a) in expected.iter().zip(on_disk.iter()) {
        if e.name != a.name
            || e.first_lba != a.first_lba
            || e.last_lba != a.last_lba
            || e.type_guid != a.type_guid
            || e.unique_guid != a.unique_guid
        {
            return Err(format!(
                "GPT partition #{} on disk ({:?} @ {}) does not match the image ({:?} @ {})",
                e.number, a.name, a.first_lba, e.name, e.first_lba
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::test_partitions;

    #[test]
    fn accepts_matching_partitions_with_or_without_names() {
        let exp = test_partitions(&["hassos-boot", "hassos-kernel0", "hassos-data"]);
        let with_names = vec![
            (1, true, Some("hassos-boot".to_string())),
            (2, true, Some("hassos-kernel0".to_string())),
            (3, true, Some("hassos-data".to_string())),
        ];
        assert!(check_partition_presence(&exp, &with_names).is_ok());
        let with_case = vec![
            (1, true, Some("HASSOS-BOOT".to_string())),
            (2, true, None),
            (3, true, Some("hassos-data".to_string())),
        ];
        assert!(check_partition_presence(&exp, &with_case).is_ok());
    }

    #[test]
    fn rejects_missing_partition_or_wrong_count() {
        let exp = test_partitions(&["hassos-boot", "hassos-data"]);
        let missing = vec![(1, true, None), (2, false, None)];
        assert!(check_partition_presence(&exp, &missing).unwrap_err().contains("#2"));
        let short = vec![(1, true, None)];
        assert!(check_partition_presence(&exp, &short).unwrap_err().contains("kernel reports 1"));
    }

    #[test]
    fn rejects_wrong_partition_name_and_number() {
        let exp = test_partitions(&["hassos-boot", "hassos-data"]);
        let wrong_name = vec![(1, true, Some("EFI System".into())), (2, true, Some("hassos-data".into()))];
        assert!(check_partition_presence(&exp, &wrong_name).unwrap_err().contains("EFI System"));
        let wrong_num = vec![(2, true, None), (1, true, None)];
        assert!(check_partition_presence(&exp, &wrong_num).is_err());
    }

    #[test]
    fn compares_gpt_layout() {
        let exp = test_partitions(&["hassos-boot", "hassos-data"]);
        assert!(check_gpt_layout(&exp, &exp).is_ok());
        let mut changed = exp.clone();
        changed[1].first_lba += 8;
        assert!(check_gpt_layout(&exp, &changed).is_err());
        let mut renamed = exp.clone();
        renamed[0].name = "other".into();
        assert!(check_gpt_layout(&exp, &renamed).is_err());
        assert!(check_gpt_layout(&exp, &exp[..1]).is_err());
    }
}
