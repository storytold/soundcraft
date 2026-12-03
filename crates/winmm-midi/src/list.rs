//! Finding a port's device number. WinMM numbers its input ports 0, 1, … in the order it lists
//! them, and the numbers move when a port goes away or comes back; a port is found again by what
//! stays: its name and its device interface path.

/// The device number the port named `name`, with interface path `id`, has in `listed` (the ports
/// in device-number order; `None` for a number that does not say what it is). `None` when it is
/// not there.
pub(crate) fn number_of<T: PartialEq>(listed: impl IntoIterator<Item = Option<(String, T)>>, name: &str, id: &T) -> Option<u32> {
    listed.into_iter().zip(0u32..).find_map(|(port, n)| port.filter(|(pname, pid)| pname == name && pid == id).map(|_| n))
}

#[cfg(test)]
mod tests {
    use super::number_of;

    fn list(ports: &[Option<(&str, &str)>]) -> Vec<Option<(String, String)>> {
        ports.iter().map(|p| p.map(|(n, i)| (n.to_string(), i.to_string()))).collect()
    }

    #[test]
    fn a_port_is_found_by_name_and_path_when_the_numbers_shift() {
        let (kb, syn) = (("KB", "path-kb"), ("SYN", "path-syn"));
        let at = |l: &[Option<(String, String)>], (name, id): (&str, &str)| number_of(l.iter().cloned(), name, &id.to_string());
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
}
