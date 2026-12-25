//! The start of the program again in place, after which the relay library, which reads the proxy variables by rules of its own, goes the way the program chose.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::process::Command;

use super::way_to_relays::{
    EXEMPT_HOSTS_VARIABLES, WEB_PROXY_VARIABLES, exempt_entries, exempt_lists_in,
    variables_passed_over_in,
};

/// The variable that marks the second start: it holds the id of the process, which the second start keeps, and the names of the variables the first passed over.
const HANDED_ON_VARIABLE: &str = "ESTAFETTE_PROXIES_PASSED_OVER";
/// What stands between the process id and the names handed on.
const PROCESS_ID_END: char = ':';
/// What stands between two names handed on.
const NAME_SEPARATOR: &str = ",";
/// What the relay library takes alone for the end of an entry of an exempt list.
const LIBRARY_ENTRY_SEPARATOR: &str = ",";

/// What the environment of the second start holds otherwise than that of the first.
pub struct SecondStart {
    passed_over: Vec<&'static str>,
    exempt_hosts: BTreeSet<String>,
    process_id: u32,
}

impl SecondStart {
    /// The second start the environment of the process calls for, none where it calls for none or this is the second.
    #[must_use]
    pub fn called_for_by(
        environment: impl Fn(&str) -> Option<OsString>,
        process_id: u32,
    ) -> Option<Self> {
        if passed_over_by_the_first_start(&environment, process_id).is_some() {
            return None;
        }
        let passed_over = variables_passed_over_in(&environment);
        let exempt_lists = exempt_lists_in(&environment);
        let exempt_hosts: BTreeSet<String> = exempt_lists
            .iter()
            .flat_map(|list| exempt_entries(list))
            .collect();
        let each_list_names_them_all = exempt_lists
            .iter()
            .all(|list| entries_the_library_reads(list) == exempt_hosts);
        (!passed_over.is_empty() || !each_list_names_them_all).then_some(Self {
            passed_over,
            exempt_hosts,
            process_id,
        })
    }

    /// Gives the program to be started the environment of the second start.
    pub fn prepare(&self, program: &mut Command) {
        for variable in &self.passed_over {
            program.env_remove(variable);
        }
        let exempt_hosts: Vec<&str> = self.exempt_hosts.iter().map(String::as_str).collect();
        for variable in EXEMPT_HOSTS_VARIABLES {
            program.env(variable, exempt_hosts.join(LIBRARY_ENTRY_SEPARATOR));
        }
        let names = self.passed_over.join(NAME_SEPARATOR);
        program.env(
            HANDED_ON_VARIABLE,
            format!("{}{PROCESS_ID_END}{names}", self.process_id),
        );
    }
}

/// The variables passed over because the proxy each names is of another scheme, by this start of the process or by the one before it.
#[must_use]
pub fn variables_passed_over(
    environment: impl Fn(&str) -> Option<OsString>,
    process_id: u32,
) -> Vec<&'static str> {
    passed_over_by_the_first_start(&environment, process_id)
        .unwrap_or_else(|| variables_passed_over_in(environment))
}

/// The variables the first start of the process handed on, none where this is the first.
fn passed_over_by_the_first_start(
    environment: impl Fn(&str) -> Option<OsString>,
    process_id: u32,
) -> Option<Vec<&'static str>> {
    let handed_on = environment(HANDED_ON_VARIABLE)?.into_string().ok()?;
    let (marked_process, names) = handed_on.split_once(PROCESS_ID_END)?;
    (marked_process == process_id.to_string()).then(|| {
        WEB_PROXY_VARIABLES
            .into_iter()
            .filter(|variable| names.split(NAME_SEPARATOR).any(|name| name == *variable))
            .collect()
    })
}

/// The entries of an exempt list as the relay library separates them, in lower case.
fn entries_the_library_reads(exempt_list: &str) -> BTreeSet<String> {
    exempt_list
        .split(LIBRARY_ENTRY_SEPARATOR)
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::num::NonZeroUsize;

    use super::*;
    use crate::seeded_draws::Draws;

    const PROPERTY_CASES: u64 = 2000;
    const PROCESS_IDS_DRAWN: NonZeroUsize = NonZeroUsize::new(99_999).unwrap();
    const LONGEST_LIST: NonZeroUsize = NonZeroUsize::new(4).unwrap();
    const PLANTED_PASSWORD: &str = "planted-password";
    const SPEC_PROXY_VARIABLES: [&str; 4] =
        ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"];
    const SPEC_EXEMPT_VARIABLES: [&str; 2] = ["NO_PROXY", "no_proxy"];
    const SPEC_HANDED_ON: &str = "ESTAFETTE_PROXIES_PASSED_OVER";

    type Variables = BTreeMap<String, OsString>;

    fn lookup(variables: &Variables) -> impl Fn(&str) -> Option<OsString> {
        |name| variables.get(name).cloned()
    }

    /// The environment of the second start, as the operating system would hand it over.
    fn environment_after(second_start: &SecondStart, mut variables: Variables) -> Variables {
        let mut program = Command::new("estafette");
        second_start.prepare(&mut program);
        for (name, value) in program.get_envs() {
            let name = name.to_str().unwrap().to_owned();
            match value {
                Some(value) => variables.insert(name, value.to_owned()),
                None => variables.remove(&name),
            };
        }
        variables
    }

    /// Proxy variables drawn into the environment, with those of another scheme before the first of the web proxy scheme.
    fn draw_proxies(draws: &mut Draws, variables: &mut Variables) -> Vec<&'static str> {
        let mut passed_over = Vec::new();
        let mut decided = false;
        for variable in SPEC_PROXY_VARIABLES {
            match draws.pick(&["unset", "empty", "socks5://", "http://"]) {
                "unset" => {}
                "empty" => drop(variables.insert(variable.to_owned(), OsString::new())),
                scheme => {
                    let address = format!("{scheme}user:{PLANTED_PASSWORD}@proxy.example:1080");
                    variables.insert(variable.to_owned(), address.into());
                    decided |= scheme == "http://";
                    if !decided {
                        passed_over.push(variable);
                    }
                }
            }
        }
        passed_over
    }

    /// Exempt lists drawn into the environment, with every host they name and whether the relay library reads each of them as all those hosts.
    fn draw_exempt_lists(draws: &mut Draws, variables: &mut Variables) -> (BTreeSet<String>, bool) {
        let mut lists_read = Vec::new();
        let mut named = BTreeSet::new();
        for variable in SPEC_EXEMPT_VARIABLES {
            if draws.pick(&["unset", "set"]) == "set" {
                let separator = draws.pick(&[",", ", ", " "]);
                let hosts: Vec<String> = (0..draws.usize_below(LONGEST_LIST))
                    .map(|_host| draws.pick(&["one.example", "10.0.0.0/8", ".three.example"]))
                    .map(str::to_owned)
                    .collect();
                variables.insert(variable.to_owned(), hosts.join(separator).into());
                named.extend(hosts.iter().cloned());
                lists_read.push(if separator == " " && hosts.len() > 1 {
                    BTreeSet::from([hosts.join(separator)])
                } else {
                    hosts.into_iter().collect()
                });
            }
        }
        let each_read_whole = lists_read.iter().all(|list| *list == named);
        (named, each_read_whole)
    }

    #[test]
    fn session_from_what_it_is_handed_decision_16_a_second_start_is_called_for_once_and_leaves_the_library_no_proxy_passed_over_and_one_exempt_list()
     {
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let process_id = u32::try_from(draws.usize_below(PROCESS_IDS_DRAWN)).unwrap();
            let mut first = Variables::new();
            let passed_over = draw_proxies(&mut draws, &mut first);
            let (exempt, each_list_read_whole) = draw_exempt_lists(&mut draws, &mut first);

            let called_for = SecondStart::called_for_by(lookup(&first), process_id);

            assert_eq!(
                variables_passed_over(lookup(&first), process_id),
                passed_over,
                "case {case}"
            );
            let Some(second_start) = called_for else {
                assert!(
                    passed_over.is_empty() && each_list_read_whole,
                    "case {case}: {first:?}"
                );
                continue;
            };
            assert!(
                !(passed_over.is_empty() && each_list_read_whole),
                "case {case}: {first:?}"
            );
            let second = environment_after(&second_start, first.clone());
            assert!(
                SecondStart::called_for_by(lookup(&second), process_id).is_none(),
                "case {case}"
            );
            assert_eq!(
                variables_passed_over(lookup(&second), process_id),
                passed_over,
                "case {case}"
            );
            assert_eq!(
                second[SPEC_HANDED_ON].to_str().unwrap(),
                format!("{process_id}:{}", passed_over.join(",")),
                "case {case}"
            );
            for variable in SPEC_PROXY_VARIABLES {
                let wanted = first
                    .get(variable)
                    .filter(|_value| !passed_over.contains(&variable));
                assert_eq!(second.get(variable), wanted, "case {case}: {variable}");
            }
            for variable in SPEC_EXEMPT_VARIABLES {
                let list = second[variable].to_str().unwrap();
                let read: BTreeSet<String> = list
                    .split(',')
                    .filter(|entry| !entry.is_empty())
                    .map(str::to_owned)
                    .collect();
                assert_eq!(read, exempt, "case {case}: {variable}");
            }
        }
    }
}
