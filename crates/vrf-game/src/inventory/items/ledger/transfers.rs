#![forbid(unsafe_code)]

//! A transition needs a unique reference in each direction. Failure to
//! verify an edge leaves an audit entry, without creating a receipt.
use super::{Track, View, at, one, value, *};

impl View<'_> {
    fn proxy(&self, write: Write, kind: Kind) -> Option<Proxy> {
        let id = write.value?;
        let time = write.time_ms();
        let links = self.book.owners.get(&(id, time))?;
        if one(links.iter().copied()) != Some(write)
            || !self.live(id, time)
            || self.actors.get(id)?.opened.time != time
            || !self.live(write.actor(), time)
        {
            return None;
        }
        let key = if kind == Kind::Flight {
            Member::FlightItem
        } else {
            Member::GroundItem
        };
        let reference = one(self.book.seq(id, key).iter().copied())?;
        if reference.value != Some(write.actor()) || reference.time_ms() != time {
            return None;
        }
        let closed = self.close(id);
        Some(Proxy {
            actor: self.generation(id)?,
            kind,
            reference,
            last_owner: self.book.single(id, Member::LastOwner, time),
            silent: self.book.single(id, Member::Silent, time),
            closed_ms: closed.map(|c| c.time),
            close_row: closed.map(|c| c.ordinal),
            relaunch_call: None,
        })
    }
    fn release(
        &self,
        item: Generation,
        owner: Write,
        sender: Holder,
        target: Kind,
    ) -> Option<Release> {
        let time = owner.time_ms();
        let restriction = self.book.single(item.guid, Member::Restriction, time)?;
        if restriction.value != Some(sender.body)
            || restriction.position.source.packet_id != owner.position.source.packet_id
            || restriction.row() <= owner.row()
            || owner.value == Some(sender.body)
        {
            return None;
        }
        let outgoing_slot = self.departure(sender, owner)?;
        let inputs = self
            .book
            .output
            .inputs
            .iter()
            .copied()
            .filter(|input| {
                let when = input.position.source.time_ms;
                input.body == sender.body
                    && input.player == sender.player
                    && match input.action {
                        InputAction::ButtonSixPressed => when.abs_diff(time) <= 50,
                        InputAction::Relinquish(guid) => guid == item.guid && when == time,
                    }
            })
            .collect();
        Some(Release {
            item,
            owner,
            sender,
            phase: self.phase(time),
            target,
            restriction,
            outgoing_slot,
            death: None,
            inputs,
        })
    }
    fn storage(&self, item: Generation, start: Write, previous: Holder) -> Option<Storage> {
        let time = start.time_ms();
        let marker = self.book.single(item.guid, Member::MoveToStorage, time)?;
        let flag = self.book.single(item.guid, Member::Persistent, time)?;
        if self.phase(time) != Some(RoundPhase::Reset)
            || marker.value != Some(1)
            || flag.value != Some(1)
        {
            return None;
        }
        let departure = self
            .departure(previous, start)
            .filter(|s| s.contents.value == Some(0) && s.contents.time_ms() == time);
        Some(Storage {
            item,
            start,
            marker,
            flag,
            previous,
            end: None,
            returned: None,
            rounds_later: None,
            prior_death: None,
            revival_rows: Vec::new(),
            departure,
        })
    }
}

impl Track<'_, '_> {
    pub(super) fn leave(&mut self, w: Write, target: Kind) -> Result<(), Issue> {
        let id = self.item.guid;
        let body = value(self.previous).ok_or(Issue::Sender)?;
        let time = w.time_ms().checked_sub(1).ok_or(Issue::Sender)?;
        let sender = self
            .view
            .holder(id, body, time, false)
            .ok_or(Issue::Sender)?;
        let b = self.view.book;
        if self.holder.is_none_or(|h| h.player != sender.player)
            || [Member::Instigator, Member::Attachment]
                .into_iter()
                .any(|key| value(at(b.seq(id, key), time)) != Some(body))
        {
            return Err(Issue::Sender);
        }
        if target == Kind::Zero {
            if value(b.single(id, Member::Instigator, w.time_ms())) != Some(0) {
                return Err(Issue::Clear);
            }
            if let Some(record) = self.view.storage(self.item, w, sender) {
                self.storage = Some(self.out.storage.len());
                self.out.storage.push(record);
            }
        } else {
            self.path.clear();
            let release = self
                .view
                .release(self.item, w, sender, target)
                .ok_or(Issue::Release)?;
            self.release = Some(self.out.releases.len());
            self.out.releases.push(release);
        }
        Ok(())
    }
    fn relaunch(&self, w: Write) -> Option<Pickup> {
        let b = self.view.book;
        let time = w.time_ms();
        let pickup = one(b.picked.get(&(self.item.guid, time))?.iter().copied())?;
        let block = b.single(self.item.guid, Member::Restriction, time)?;
        (pickup.player.is_some()
            && pickup.last_row < w.row()
            && block.row() > w.row()
            && block.value == Some(pickup.first.actor())
            && block.position.source.packet_id == w.position.source.packet_id)
            .then_some(pickup)
    }
    pub(super) fn enter_proxy(&self, edge: &mut Edge) {
        let w = edge.position;
        let time = w.time_ms();
        let b = self.view.book;
        let id = self.item.guid;
        let drop = self.release.and_then(|i| self.out.releases.get(i));
        let (Some(mut proxy), Some(release)) = (self.view.proxy(w, edge.after), drop) else {
            edge.failures.push(Issue::Proxy);
            return;
        };
        if self.path.iter().any(|v| v.actor == proxy.actor)
            || value(b.single(id, Member::Attachment, time)) != w.value
            || value(at(b.seq(id, Member::Instigator), time)) != Some(0)
            || (edge.before == Kind::Body
                && value(b.single(id, Member::Instigator, time)) != Some(0))
        {
            edge.failures.push(Issue::ProxyLinks);
        }
        match (edge.before, edge.after) {
            (Kind::Ground, Kind::Flight) => proxy.relaunch_call = self.relaunch(w),
            (_, Kind::Ground) => {
                let expected = if self.path.len() == 1 {
                    Some(release.sender.body)
                } else {
                    self.proxy
                        .and_then(|v| v.relaunch_call)
                        .map(|p| p.first.actor())
                };
                if value(proxy.last_owner) != expected
                    || (expected.is_none()
                        && !b.seq(proxy.actor.guid, Member::LastOwner).is_empty())
                {
                    edge.failures.push(Issue::LastOwner);
                }
            }
            _ => {}
        }
        edge.proxy = Some(proxy);
    }

    fn return_item(&mut self, edge: &mut Edge, holder: Holder) {
        let time = edge.position.time_ms();
        let valid = value(
            self.view
                .book
                .single(self.item.guid, Member::Persistent, time),
        ) == Some(0)
            && self.view.phase(time) == Some(RoundPhase::RoundStart);
        let Some(entry) = self
            .storage
            .and_then(|i| self.out.storage.get_mut(i))
            .filter(|s| valid && s.previous.player == holder.player)
        else {
            edge.failures.push(Issue::Return);
            return;
        };
        if edge.failures.is_empty() {
            entry.end = Some(edge.position);
            entry.returned = Some(holder);
            entry.rounds_later = self
                .view
                .number(time)
                .zip(self.view.number(entry.start.time_ms()))
                .and_then(|(a, b)| a.checked_sub(b));
            self.storage = None;
        }
    }

    pub(super) fn enter_body(&mut self, edge: &mut Edge, pull: Option<Pull>) {
        let id = self.item.guid;
        let w = edge.position;
        let Some(body) = w.value else { return };
        let b = self.view.book;
        let time = w.time_ms();
        let holder = self
            .view
            .holder(id, body, time, true)
            .or_else(|| match edge.before {
                Kind::Zero => None,
                _ => self.view.late_holder(id, w),
            });
        let Some(holder) = holder.filter(|_| {
            value(b.single(id, Member::Instigator, time)) == Some(body)
                && value(at(b.seq(id, Member::Attachment), time)) == Some(body)
        }) else {
            edge.failures.push(Issue::Holder);
            return;
        };
        edge.holder = Some(holder);
        match edge.before {
            Kind::Unseen => {
                if self
                    .view
                    .actors
                    .get(id)
                    .is_none_or(|a| a.opened.time != time)
                {
                    edge.failures.push(Issue::Origin);
                } else if edge.verified() {
                    self.origin = Some(holder);
                    self.purchase = self.view.purchase(id, time, holder);
                }
            }
            Kind::Zero => self.return_item(edge, holder),
            _ => match self.receipt(w, holder, pull) {
                None => edge.failures.push(Issue::Receipt),
                Some(receipt) if edge.verified() => {
                    if let (Some(p), Some(last)) = (receipt.pull, self.out.pulls.last_mut()) {
                        *last = p;
                    }
                    self.out.receipts.push(receipt);
                }
                _ => {}
            },
        }
    }

    fn receipt(&self, owner: Write, holder: Holder, mut pull: Option<Pull>) -> Option<Receipt> {
        let id = self.item.guid;
        let time = owner.time_ms();
        let release = self.release?;
        let before = self.out.releases.get(release)?;
        let b = self.view.book;
        let pickup = one(b.picked.get(&(id, time))?.iter().copied())?;
        let source = b.single(id, Member::Instigator, time)?;
        let attachment = b.single(id, Member::Attachment, time)?;
        if pickup.first.actor() != holder.body
            || pickup.player != Some(holder.player)
            || pickup.last_row >= owner.row().min(holder.slot.contents.row())
            || source.value != Some(holder.body)
            || attachment.value != Some(holder.body)
        {
            return None;
        }
        let route = match &mut pull {
            Some(p) => {
                if p.body != holder.body || p.player != holder.player || p.clear.is_none() {
                    return None;
                }
                p.receipt_row = Some(pickup.first.row());
                Route::Pull
            }
            None if self.path.is_empty() => Route::Direct,
            None if self.kind == Kind::Flight => Route::Air,
            None if self.path.len() > 2 => Route::Reland,
            None => Route::Ground,
        };
        let previous_item = time
            .checked_sub(1)
            .and_then(|ms| b.slot(holder.body, holder.slot.index, ms))
            .and_then(|s| s.contents.value)
            .filter(|v| b.guns.contains_key(v));
        let same_class_slot = previous_item.is_some_and(|v| b.guns.get(&v) == b.guns.get(&id));
        let end = time.saturating_add(50);
        let main = b.seq(holder.body, Member::Hand);
        let hand = if at(main, end).is_some() {
            main
        } else {
            b.seq(holder.body, Member::LegacyHand)
        };
        let equip_within_50 = hand[hand.partition_point(|v| v.time_ms() < time)..]
            .iter()
            .take_while(|v| v.time_ms() <= end)
            .find(|w| w.value == Some(id))
            .copied();
        let revival_rows = b
            .raised
            .get(&holder.body)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&row| before.owner.row() < row && row < pickup.first.row())
            .collect();
        Some(Receipt {
            item: self.item,
            route,
            release,
            pickup,
            holder,
            owner,
            source,
            attachment,
            proxies: self.path.clone(),
            pull,
            phase: self.view.phase(time),
            relation: b.relation(before.sender.player, holder.player, pickup.first.position),
            previous_item,
            replacement: Replacement::None,
            same_class_slot,
            same_class_ground: 0,
            equip_within_50,
            restriction: at(b.seq(id, Member::Restriction), time),
            revival_rows,
        })
    }
}
