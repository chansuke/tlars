//! `FPIntSet` + `MemFPIntSet` (`tlc2/tool/fp/dfid`): the fingerprints DFID has seen, each
//! with a status word. The low two bits are DONE (every successor is done) and LEVELED (no
//! need to explore it again in this iteration); the rest is the iteration that found it.
//!
//! TLC keeps the iteration (`Level`) and the value of the LEVELED bit that means "leveled
//! in this iteration" (`Leveled`) in statics; with one checker per run they live here.

const DONE_MASK: i32 = 0x1;
const LEVELED_MASK: i32 = 0x2;
pub(crate) const NEW: i32 = 0;
pub(crate) const DONE: i32 = 1;

const MAX_LOAD: u64 = 20;
const LOG_INITIAL_CAPACITY: u32 = 16;

pub(crate) struct MemFpIntSet {
    /// Buckets of `(high int, low int, status)` triples, as TLC's `int[][]`.
    table: Vec<Option<Vec<i32>>>,
    count: u64,
    threshold: u64,
    mask: i64,
    /// `FPIntSet.Level`.
    level: i32,
    /// `FPIntSet.Leveled`.
    leveled: i32,
}

impl MemFpIntSet {
    pub(crate) fn new() -> MemFpIntSet {
        let capacity = 1usize << LOG_INITIAL_CAPACITY;
        MemFpIntSet {
            table: vec![None; capacity],
            count: 0,
            threshold: capacity as u64 * MAX_LOAD,
            mask: capacity as i64 - 1,
            level: 1,
            leveled: 0,
        }
    }

    pub(crate) fn size(&self) -> u64 {
        self.count
    }

    /// `FPIntSet.incLevel()`: the next iteration, in which every LEVELED bit set so far
    /// reads as not leveled.
    pub(crate) fn inc_level(&mut self) {
        self.level += 1;
        self.leveled = 2 - self.leveled;
    }

    pub(crate) fn is_completed(&self, status: i32) -> bool {
        (status & LEVELED_MASK) == self.leveled || (status & DONE_MASK) == DONE
    }

    pub(crate) fn is_leaf(&self, status: i32) -> bool {
        status == NEW || get_level(status) == self.level
    }

    fn bucket(&self, fp: i64) -> usize {
        (fp & self.mask) as usize
    }

    fn find(&self, fp: i64) -> Option<(usize, usize)> {
        let index = self.bucket(fp);
        let list = self.table[index].as_ref()?;
        (0..list.len()).step_by(3).find(|&i| entry_fp(list, i) == fp).map(|i| (index, i))
    }

    /// `setLeveled(fp)`: `fp` is in the set, because DFID only levels a state it explores.
    pub(crate) fn set_leveled(&mut self, fp: i64) {
        let (index, i) = self.find(fp).expect("MemFPIntSet.setLeveled: The fp must have been in the set.");
        let leveled = self.leveled;
        let list = self.table[index].as_mut().expect("found above");
        list[i + 2] = (list[i + 2] & !LEVELED_MASK) | leveled;
    }

    /// `setStatus(fp, status)`: ORs `status` into a known fingerprint and returns the old
    /// word, or adds it at this iteration and returns NEW.
    pub(crate) fn set_status(&mut self, fp: i64, status: i32) -> i32 {
        if let Some((index, i)) = self.find(fp) {
            let list = self.table[index].as_mut().expect("found above");
            let old = list[i + 2];
            list[i + 2] = old | status;
            return old;
        }
        if self.count >= self.threshold {
            self.rehash();
        }
        let index = self.bucket(fp);
        let entry = [(fp >> 32) as i32, fp as i32, (self.level << 2) | self.leveled | status];
        self.table[index].get_or_insert_with(Vec::new).extend_from_slice(&entry);
        self.count += 1;
        NEW
    }

    pub(crate) fn get_status(&self, fp: i64) -> i32 {
        match self.find(fp) {
            Some((index, i)) => self.table[index].as_ref().expect("found above")[i + 2],
            None => NEW,
        }
    }

    /// `rehash()`: twice the buckets, each list split on the next bit of the low word. A
    /// list that splits is copied backwards into its two halves.
    fn rehash(&mut self) {
        let old_capacity = self.table.len();
        let mut table: Vec<Option<Vec<i32>>> = vec![None; old_capacity * 2];
        let one_bit = old_capacity as i32;
        for (i, list) in std::mem::take(&mut self.table).into_iter().enumerate() {
            let Some(list) = list else { continue };
            let goes_up = |j: usize| (list[j + 1] & one_bit) != 0;
            let up = (0..list.len()).step_by(3).filter(|&j| goes_up(j)).count();
            let down = list.len() / 3 - up;
            if down == 0 {
                table[i + old_capacity] = Some(list);
            } else if up == 0 {
                table[i] = Some(list);
            } else {
                let mut list0 = Vec::with_capacity(down * 3);
                let mut list1 = Vec::with_capacity(up * 3);
                for j in (0..list.len()).step_by(3).rev() {
                    let target = if goes_up(j) { &mut list1 } else { &mut list0 };
                    target.extend_from_slice(&list[j..j + 3]);
                }
                table[i] = Some(list0);
                table[i + old_capacity] = Some(list1);
            }
        }
        self.threshold *= 2;
        self.mask = table.len() as i64 - 1;
        self.table = table;
    }

    /// `checkFPs()`: the least distance between two stored fingerprints, for the "based on
    /// the actual fingerprints" estimate. TLC rebuilds each fingerprint with the low word
    /// sign-extended, takes `Math.abs` of the wrapped difference within a bucket, and drops
    /// a difference that wrapped negative across buckets; all three are kept.
    pub(crate) fn check_fps(&self) -> i64 {
        let mut dis = i64::MAX;
        let buckets: Vec<(usize, &Vec<i32>)> = self.table.iter().enumerate().filter_map(|(i, b)| b.as_ref().map(|b| (i, b))).collect();
        for (n, (_, bucket)) in buckets.iter().enumerate() {
            for j in (0..bucket.len()).step_by(3) {
                let x = sign_extended(bucket, j);
                for k in (j + 3..bucket.len()).step_by(3) {
                    dis = dis.min(x.wrapping_sub(sign_extended(bucket, k)).wrapping_abs());
                }
                for (_, other) in &buckets[n + 1..] {
                    for m in (0..other.len()).step_by(3) {
                        let y = sign_extended(other, m);
                        let d = if x > y { x.wrapping_sub(y) } else { y.wrapping_sub(x) };
                        if d >= 0 {
                            dis = dis.min(d);
                        }
                    }
                }
            }
        }
        dis
    }
}

/// `FPIntSet.isDone(status)`.
pub(crate) fn is_done(status: i32) -> bool {
    (status & DONE_MASK) == DONE
}

/// `FPIntSet.getLevel(status)`: `status >>> 2`.
pub(crate) fn get_level(status: i32) -> i32 {
    ((status as u32) >> 2) as i32
}

/// `((long) list[i] << 32) | ((long) list[i+1] & 0xFFFFFFFFL)`.
fn entry_fp(list: &[i32], i: usize) -> i64 {
    (i64::from(list[i]) << 32) | (i64::from(list[i + 1]) & 0xFFFF_FFFF)
}

/// `((long) bucket[j]) << 32 | bucket[j+1]`, which `checkFPs` writes without the mask.
fn sign_extended(list: &[i32], i: usize) -> i64 {
    (i64::from(list[i]) << 32) | i64::from(list[i + 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_fingerprint_takes_the_iteration_and_the_old_word_comes_back() {
        let mut set = MemFpIntSet::new();
        assert_eq!(set.set_status(7, NEW), NEW);
        assert_eq!(set.get_status(7), 1 << 2);
        set.inc_level();
        assert_eq!(set.set_status(7, DONE), 1 << 2);
        assert_eq!(set.get_status(7), (1 << 2) | DONE);
        assert_eq!(set.size(), 1);
    }

    #[test]
    fn leveled_flips_meaning_each_iteration() {
        let mut set = MemFpIntSet::new();
        set.set_status(7, NEW);
        set.inc_level();
        assert!(!set.is_completed(set.get_status(7)));
        set.set_leveled(7);
        assert!(set.is_completed(set.get_status(7)));
        set.inc_level();
        assert!(!set.is_completed(set.get_status(7)));
    }

    #[test]
    fn rehash_keeps_every_status() {
        let mut set = MemFpIntSet::new();
        let n = (1u64 << LOG_INITIAL_CAPACITY) * MAX_LOAD + 10;
        for i in 0..n as i64 {
            set.set_status(i * 0x1_0000_0001, NEW);
        }
        assert_eq!(set.table.len(), 2 << LOG_INITIAL_CAPACITY);
        for i in 0..n as i64 {
            assert_eq!(set.get_status(i * 0x1_0000_0001), 1 << 2);
        }
    }

    /// The low word of `-1` is all ones, so `checkFPs` sees it as `-1` and not `2^32 - 1`.
    #[test]
    fn check_fps_sign_extends_the_low_word() {
        let mut set = MemFpIntSet::new();
        set.set_status(0xFFFF_FFFF, NEW);
        set.set_status(1, NEW);
        assert_eq!(set.check_fps(), 2);
    }
}
