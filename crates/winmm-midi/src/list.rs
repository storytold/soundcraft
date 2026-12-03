//! Finding a port's device number. WinMM numbers its input ports 0, 1, … in the order it lists
//! them, and the numbers move when a port goes away or comes back; a port is found again by what
//! stays: its name and its device interface path. A port whose driver gives no interface path
//! (an empty one here) is found by its name and its place among the ports of that name without
//! one: the first, the second, …

/// The device number of the `nth` port (from 0) named `name`, with interface path `id`, in
/// `listed` (the ports in device-number order; `None` for a number that does not say what it is).
/// `None` when it is not there.
pub(crate) fn number_of<T: PartialEq>(listed: impl IntoIterator<Item = Option<(String, T)>>, name: &str, id: &T, nth: usize) -> Option<u32> {
    listed.into_iter().zip(0u32..).filter_map(|(port, n)| port.filter(|(pname, pid)| pname == name && pid == id).map(|_| n)).nth(nth)
}

/// For each port of `listed` (in device-number order), how many ports before it have the same
/// name and interface path: what [`number_of`] takes as `nth`.
pub(crate) fn places<T: PartialEq>(listed: &[(String, T)]) -> Vec<usize> {
    listed.iter().enumerate().map(|(i, port)| listed.iter().take(i).filter(|p| *p == port).count()).collect()
}

#[cfg(test)]
mod tests {
    use super::{number_of, places};

    fn list(ports: &[Option<(&str, &str)>]) -> Vec<Option<(String, String)>> {
        ports.iter().map(|p| p.map(|(n, i)| (n.to_string(), i.to_string()))).collect()
    }

    #[test]
    fn a_port_is_found_by_name_and_path_when_the_numbers_shift() {
        let (kb, syn) = (("KB", "path-kb"), ("SYN", "path-syn"));
        let at = |l: &[Option<(String, String)>], (name, id): (&str, &str)| number_of(l.iter().cloned(), name, &id.to_string(), 0);
        let before = list(&[Some(kb), Some(syn)]);
        assert_eq!((at(&before, kb), at(&before, syn)), (Some(0), Some(1)));
        // KB goes away: SYN moves to number 0, and KB is not found at the number it had.
        let gone = list(&[Some(syn)]);
        assert_eq!((at(&gone, kb), at(&gone, syn)), (None, Some(0)));
        // KB comes back after SYN: it is found at its new number, SYN at its own.
        let back = list(&[Some(syn), Some(kb)]);
        assert_eq!((at(&back, kb), at(&back, syn)), (Some(1), Some(0)));
        // A number that does not answer still counts; a port of the same name on another path is
        // another port.
        let odd = list(&[None, Some(("KB", "path-other")), Some(kb)]);
        assert_eq!(at(&odd, kb), Some(2));
    }

    #[test]
    fn ports_without_an_interface_path_are_found_by_name_and_place() {
        // Two ports of one legacy driver with the same name and no interface path, and a port
        // with a path between them.
        let listed = [("Cable".to_string(), String::new()), ("KB".to_string(), "path-kb".to_string()), ("Cable".to_string(), String::new())];
        assert_eq!(places(&listed), [0, 0, 1]);
        let numbered: Vec<Option<(String, String)>> = listed.iter().cloned().map(Some).collect();
        let at = |l: &[Option<(String, String)>], nth| number_of(l.iter().cloned(), "Cable", &String::new(), nth);
        assert_eq!((at(&numbered, 0), at(&numbered, 1)), (Some(0), Some(2)));
        // KB goes away: the second cable moves to number 1 and is still found.
        let gone = list(&[Some(("Cable", "")), Some(("Cable", ""))]);
        assert_eq!((at(&gone, 0), at(&gone, 1)), (Some(0), Some(1)));
        // A third one is not there.
        assert_eq!(at(&gone, 2), None);
    }
}
