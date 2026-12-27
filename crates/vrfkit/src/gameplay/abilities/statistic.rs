use super::{Change, Effect, History, Label, window};

macro_rules! statistics {
    (@key $name:ident $key:literal) => { $key };
    (@key $name:ident) => { stringify!($name) };
    ($($code:literal => $name:ident $table:ident $($key:literal)?,)+) => {
        /// Measured 7-bit statistic codes. Names retain the string-table
        /// spelling. A label alone establishes neither the target's team
        /// nor what was visible to a player.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        #[non_exhaustive]
        pub enum Statistic { $($name = $code,)+ }

        impl Statistic {
            /// Measured entries in numeric order.
            pub const ALL: &'static [Self] = &[$(Self::$name,)+];

            /// Look up a code independently of the label. To check an
            /// observed pair, use [`Effect::statistic_kind`].
            #[must_use]
            pub const fn from_code(code: u8) -> Option<Self> {
                match code {
                    $($code => Some(Self::$name),)+
                    _ => None,
                }
            }

            #[must_use]
            pub const fn code(self) -> u8 { self as u8 }

            /// Full path of the expected string table.
            #[must_use]
            pub const fn table(self) -> &'static str {
                match self { $(Self::$name => window::$table,)+ }
            }

            /// Exact key, including any wire prefix.
            #[must_use]
            pub const fn key(self) -> &'static str {
                match self { $(Self::$name => statistics!(@key $name $($key)?),)+ }
            }
        }
    };
}

statistics! {
     0 => EnemiesBlinded GLOBAL,
     1 => DamageDealt REPORT,
     2 => Kills REPORT,
     3 => Assists MATCH,
     4 => EnemiesDazed REPORT,
     5 => EnemiesDisplaced REPORT,
     6 => EnemiesRevealed REPORT,
     7 => EnemiesBlocked REPORT,
     8 => EnemiesNearsighted GLOBAL,
     9 => HealingDone REPORT,
    10 => AlliesStimmed REPORT,
    12 => EnemiesSlowed REPORT,
    13 => DamageReceived MATCH,
    14 => BoostKills REPORT,
    15 => EnemiesSpotted REPORT,
    16 => EnemiesVulnerabled GLOBAL,
    17 => AlliesBlinded GLOBAL,
    18 => EnemiesDetained REPORT,
    19 => EnemiesSuppressed GLOBAL,
    25 => ShotsFired GLOBAL "AbilityStat_ShotsFired",
    27 => TimeSprinting REPORT,
    35 => EnemiesMarked REPORT,
    36 => EnemiesSeized REPORT,
    50 => AlliesConcussed REPORT,
    51 => AlliesSeized REPORT,
    53 => AlliesMarked REPORT,
    56 => AlliesSlowed GLOBAL,
    57 => EnemiesJammed GLOBAL,
    62 => UtilDestroyed GLOBAL,
    65 => DebuffResisted GLOBAL,
    67 => AlliesHealed GLOBAL,
    68 => EnemiesHealed GLOBAL,
    73 => AlliesDetained GLOBAL,
}

impl Statistic {
    /// Require all three parts of the observed identity.
    #[must_use]
    pub fn resolve(code: u8, label: &Label) -> Option<Self> {
        Self::from_code(code).filter(|s| s.table() == label.table && s.key() == label.key.as_ref())
    }
}

impl Effect {
    /// Unknown or inconsistent pairs remain in the original writes.
    #[must_use]
    pub fn statistic_kind(&self) -> Option<Statistic> {
        Statistic::resolve(self.statistic.value, &self.label.value)
    }
}

impl History {
    /// Look up a change's frame and effect indices within this history.
    #[must_use]
    pub fn effect(&self, change: &Change) -> Option<&Effect> {
        self.frames
            .get(change.frame)?
            .values
            .effects
            .get(change.effect as usize)
    }

    /// New and changed values for one verified statistic in observation order.
    pub fn changes_for(
        &self,
        statistic: Statistic,
    ) -> impl DoubleEndedIterator<Item = (&Change, &Effect)> {
        self.changes.iter().filter_map(move |change| {
            let effect = self.effect(change)?;
            (effect.statistic_kind() == Some(statistic)).then_some((change, effect))
        })
    }
}
