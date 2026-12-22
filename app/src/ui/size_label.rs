//! 回收站占用空间标签的格式化。
//!
//! 使用 1024 进制，单位与 Windows 资源管理器一致；为了任务栏上的宽度稳定，
//! 小于 10 保留 1 位小数，达到 10 后取整。四舍五入后若达到 1024，则进位到下一单位。

const UNITS: [&str; 6] = ["KB", "MB", "GB", "TB", "PB", "EB"];

pub fn format_size(bytes: i64) -> String {
    let bytes = bytes.max(0) as u64;
    if bytes < 1024 {
        return format!("{bytes} B");
    }

    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    loop {
        // 9.95 以上取整会变成 10，直接显示“10 MB”而不是“10.0 MB”。
        let text = if value < 9.95 {
            format!("{value:.1}")
        } else {
            format!("{value:.0}")
        };
        // 1023.6 KB 四舍五入后会显示成 1024 KB；进位成 1.0 MB。
        if text.parse::<f64>().unwrap_or(value) >= 1024.0 && unit < UNITS.len() - 1 {
            value /= 1024.0;
            unit += 1;
            continue;
        }
        return format!("{text} {}", UNITS[unit]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_zero_and_bytes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1), "1 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(-5), "0 B");
    }

    #[test]
    fn formats_binary_units_with_compact_precision() {
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(10 * 1024), "10 KB");
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_size(128 * 1024 * 1024), "128 MB");
        assert_eq!(format_size(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(format_size(2 * 1024_i64.pow(4)), "2.0 TB");
    }

    #[test]
    fn rounds_up_across_unit_boundary() {
        assert_eq!(format_size(1024 * 1024 - 1), "1.0 MB");
        assert_eq!(format_size(1024 * 1024 * 1024 - 1), "1.0 GB");
        assert_eq!(format_size(10 * 1024 * 1024 - 1), "10 MB");
    }
}
