#![forbid(unsafe_code)]

//! Statistic codes require agreement with both the table and the label key.
use super::{
    Change, Effect, History, Label,
    window::{GLOBAL, MATCH, REPORT},
};

macro_rules! define_statistics{
    ($($variant:ident=$number:literal,$path:ident;)+)=>{
        #[derive(Clone,Copy,Debug,PartialEq,Eq,Hash)]
        #[non_exhaustive]
        #[repr(u8)]
        pub enum Statistic{$($variant=$number,)+}
        impl Statistic{
            pub const ALL:&'static [Self]=&[$(Self::$variant,)+];
            pub const fn from_code(n:u8)->Option<Self>{
                match n{$($number=>Some(Self::$variant),)+_=>None}
            }
            pub const fn table(self)->&'static str{
                match self{$(Self::$variant=>$path,)+}
            }
            const fn name(self)->&'static str{
                match self{$(Self::$variant=>stringify!($variant),)+}
            }
        }
    };
}
define_statistics! {
    EnemiesBlinded=0,GLOBAL;
    DamageDealt=1,REPORT;
    Kills=2,REPORT;
    Assists=3,MATCH;
    EnemiesDazed=4,REPORT;
    EnemiesDisplaced=5,REPORT;
    EnemiesRevealed=6,REPORT;
    EnemiesBlocked=7,REPORT;
    EnemiesNearsighted=8,GLOBAL;
    HealingDone=9,REPORT;
    AlliesStimmed=10,REPORT;
    EnemiesSlowed=12,REPORT;
    DamageReceived=13,MATCH;
    BoostKills=14,REPORT;
    EnemiesSpotted=15,REPORT;
    EnemiesVulnerabled=16,GLOBAL;
    AlliesBlinded=17,GLOBAL;
    EnemiesDetained=18,REPORT;
    EnemiesSuppressed=19,GLOBAL;
    ShotsFired=25,GLOBAL;
    TimeSprinting=27,REPORT;
    EnemiesMarked=35,REPORT;
    EnemiesSeized=36,REPORT;
    AlliesConcussed=50,REPORT;
    AlliesSeized=51,REPORT;
    AlliesMarked=53,REPORT;
    AlliesSlowed=56,GLOBAL;
    EnemiesJammed=57,GLOBAL;
    UtilDestroyed=62,GLOBAL;
    DebuffResisted=65,GLOBAL;
    AlliesHealed=67,GLOBAL;
    EnemiesHealed=68,GLOBAL;
    AlliesDetained=73,GLOBAL;
}
impl Statistic {
    pub const fn code(self) -> u8 {
        self as u8
    }
    pub const fn key(self) -> &'static str {
        match self {
            Self::ShotsFired => "AbilityStat_ShotsFired",
            v => v.name(),
        }
    }
    pub fn resolve(code: u8, label: &Label) -> Option<Self> {
        let s = Self::from_code(code)?;
        ((s.table(), s.key()) == (label.table, label.key.as_ref())).then_some(s)
    }
}
impl Effect {
    pub fn statistic_kind(&self) -> Option<Statistic> {
        Statistic::resolve(self.statistic.value, &self.label.value)
    }
}
impl History {
    pub fn effect(&self, change: &Change) -> Option<&Effect> {
        self.frames()
            .get(change.frame)?
            .values
            .effects
            .get(usize::from(change.effect))
    }
    pub fn changes_for(
        &self,
        statistic: Statistic,
    ) -> impl DoubleEndedIterator<Item = (&Change, &Effect)> {
        self.changes().iter().filter_map(move |c| {
            let effect = self.effect(c)?;
            (effect.statistic_kind() == Some(statistic)).then_some((c, effect))
        })
    }
}
