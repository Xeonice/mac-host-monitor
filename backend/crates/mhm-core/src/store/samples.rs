use anyhow::Result;
use rusqlite::{params, OptionalExtension};

use super::{MonitorStore, UPSERT_MACMON_HOURLY_SQL};
use crate::models::MacmonSampleRecord;
use crate::util::round_to;

impl MonitorStore {
    pub fn record_macmon_sample(&self, row: &MacmonSampleRecord) -> Result<()> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        conn.execute(
            "INSERT INTO macmon_samples (
               ts, host_id, cpu_pct, mem_pct, mem_pressure, gpu_pct,
               cpu_temp, gpu_temp, fan_rpm, sys_power, chip_power,
               disk_read_mb, disk_write_mb, net_in_mb, net_out_mb
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                row.ts,
                row.host_id,
                round_to(row.cpu_pct, 2),
                round_to(row.mem_pct, 2),
                round_to(row.mem_pressure, 2),
                round_to(row.gpu_pct, 2),
                round_to(row.cpu_temp, 2),
                round_to(row.gpu_temp, 2),
                row.fan_rpm,
                round_to(row.sys_power, 2),
                round_to(row.chip_power, 2),
                round_to(row.disk_read_mb, 3),
                round_to(row.disk_write_mb, 3),
                round_to(row.net_in_mb, 3),
                round_to(row.net_out_mb, 3),
            ],
        )?;
        let hour_ts = (row.ts / 3_600_000) * 3_600_000;
        let max_temp = row.cpu_temp.max(row.gpu_temp);
        conn.execute(
            UPSERT_MACMON_HOURLY_SQL,
            params![
                hour_ts,
                row.host_id,
                row.cpu_pct,
                row.cpu_pct,
                row.mem_pct,
                row.mem_pct,
                row.mem_pressure,
                row.gpu_pct,
                max_temp,
                row.sys_power,
                row.disk_read_mb,
                row.disk_write_mb,
                row.net_in_mb,
                row.net_out_mb,
            ],
        )?;
        Ok(())
    }

    pub fn get_macmon_hourly_history(
        &self,
        host_id: &str,
        since_ts: i64,
    ) -> Result<Vec<MacmonSampleRecord>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT hour_ts, host_id, samples, cpu_sum, mem_sum, mem_pressure_sum,
                    gpu_sum, temp_max, sys_power_sum, disk_read_sum, disk_write_sum,
                    net_in_sum, net_out_sum
             FROM macmon_samples_hourly
             WHERE host_id = ?1 AND hour_ts >= ?2
             ORDER BY hour_ts ASC",
        )?;
        let rows = stmt.query_map(params![host_id, since_ts], |r| {
            let samples: f64 = r.get::<_, i64>(2)?.max(1) as f64;
            let temp_max: f64 = r.get(7)?;
            Ok(MacmonSampleRecord {
                ts: r.get(0)?,
                host_id: r.get(1)?,
                cpu_pct: round_to(r.get::<_, f64>(3)? / samples, 2),
                mem_pct: round_to(r.get::<_, f64>(4)? / samples, 2),
                mem_pressure: round_to(r.get::<_, f64>(5)? / samples, 1),
                gpu_pct: round_to(r.get::<_, f64>(6)? / samples, 2),
                cpu_temp: round_to(temp_max, 1),
                gpu_temp: round_to(temp_max, 1),
                fan_rpm: 0,
                sys_power: round_to(r.get::<_, f64>(8)? / samples, 2),
                chip_power: 0.0,
                disk_read_mb: round_to(r.get::<_, f64>(9)? / samples, 2),
                disk_write_mb: round_to(r.get::<_, f64>(10)? / samples, 2),
                net_in_mb: round_to(r.get::<_, f64>(11)? / samples, 2),
                net_out_mb: round_to(r.get::<_, f64>(12)? / samples, 2),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_macmon_raw_samples(
        &self,
        host_id: &str,
        since_ts: i64,
    ) -> Result<Vec<MacmonSampleRecord>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT ts, host_id, cpu_pct, mem_pct, mem_pressure, gpu_pct,
                    cpu_temp, gpu_temp, fan_rpm, sys_power, chip_power,
                    disk_read_mb, disk_write_mb, net_in_mb, net_out_mb
             FROM macmon_samples
             WHERE host_id = ?1 AND ts >= ?2
             ORDER BY ts ASC",
        )?;
        let rows = stmt.query_map(params![host_id, since_ts], map_macmon_sample_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_latest_macmon_sample(&self, host_id: &str) -> Result<Option<MacmonSampleRecord>> {
        let conn = self.conn.lock().expect("monitor db mutex poisoned");
        let row = conn
            .query_row(
                "SELECT ts, host_id, cpu_pct, mem_pct, mem_pressure, gpu_pct,
                        cpu_temp, gpu_temp, fan_rpm, sys_power, chip_power,
                        disk_read_mb, disk_write_mb, net_in_mb, net_out_mb
                 FROM macmon_samples
                 WHERE host_id = ?1
                 ORDER BY ts DESC LIMIT 1",
                params![host_id],
                map_macmon_sample_row,
            )
            .optional()?;
        Ok(row)
    }
}

fn map_macmon_sample_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MacmonSampleRecord> {
    Ok(MacmonSampleRecord {
        ts: r.get(0)?,
        host_id: r.get(1)?,
        cpu_pct: r.get(2)?,
        mem_pct: r.get(3)?,
        mem_pressure: r.get(4)?,
        gpu_pct: r.get(5)?,
        cpu_temp: r.get(6)?,
        gpu_temp: r.get(7)?,
        fan_rpm: r.get(8)?,
        sys_power: r.get(9)?,
        chip_power: r.get(10)?,
        disk_read_mb: r.get(11)?,
        disk_write_mb: r.get(12)?,
        net_in_mb: r.get(13)?,
        net_out_mb: r.get(14)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_latest_macmon_sample_does_not_fallback_to_other_host() {
        let dir = tempfile::tempdir().unwrap();
        let store = MonitorStore::open(dir.path()).unwrap();
        store
            .record_macmon_sample(&MacmonSampleRecord {
                ts: 1_700_000_000_000,
                host_id: "host-a".into(),
                cpu_pct: 42.0,
                mem_pct: 55.0,
                mem_pressure: 30.0,
                gpu_pct: 10.0,
                cpu_temp: 50.0,
                gpu_temp: 48.0,
                fan_rpm: 1500,
                sys_power: 12.0,
                chip_power: 8.0,
                disk_read_mb: 1.0,
                disk_write_mb: 2.0,
                net_in_mb: 0.5,
                net_out_mb: 0.2,
            })
            .unwrap();

        assert!(store.get_latest_macmon_sample("host-a").unwrap().is_some());
        assert!(store.get_latest_macmon_sample("host-b").unwrap().is_none());
    }
}
