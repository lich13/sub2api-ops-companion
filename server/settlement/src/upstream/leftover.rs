//! What tells whose request a deduction was when the matching left it over.
//!
//! First a local record logged late is still paired with it. Then the length of
//! its context can place it in one user's conversation. Either needs exactly one
//! answer; anything else stays a deduction nobody is charged for.
use super::*;

/// How long after its deduction a local record may be logged.
const LATE: i64 = 60;
/// Records and local requests this far outside a cycle take part, so that the
/// adjacent cycle comes to the same pairs.
pub(crate) const PAIR_SLACK: i64 = 2 * LATE;
/// How far apart two requests of one conversation may be.
pub(crate) const CLUE_SPAN: i64 = 300;
/// Shorter contexts are alike too often.
const MIN_CONTEXT: i64 = 8_000;
/// A request reads the whole context of the one before it from the cache, up to
/// this many tokens.
const UNCACHED: i64 = 3;
/// The models on which this was checked against requests with a known user.
const MODELS: [&str; 1] = ["gpt-6.3-astra"];

fn second(at: &str) -> Result<i64> {
    Ok(micros(at)?.div_euclid(1_000_000))
}

/// Pairs of a deduction (its row) and a local record (its ID).
#[derive(Default)]
pub(super) struct Late {
    pub pairs: BTreeMap<i64, i64>,
    /// Deductions with some local record of their own, paired or not.
    pub local: HashSet<i64>,
}

/// Pair deductions with local records of the same model and tokens that were
/// logged up to a minute later, one to one. `left` holds every deduction and
/// `usage` every local record that the matching left over, `missing` the rows it
/// had no candidate for: only these are paired.
pub(super) fn pair_late(
    left: &[&BillRow],
    missing: &HashSet<i64>,
    usage: &[&UsageRow],
    details: &BTreeMap<i64, RequestDetail>,
) -> Result<Late> {
    let mut by_tokens: HashMap<Signature<'_>, Vec<(i64, i64)>> = HashMap::new();
    for local in usage {
        let Some(detail) = details.get(&local.id) else {
            continue;
        };
        let Some(tokens) = detail.tokens().filter(|t| t.iter().any(|n| *n > 0)) else {
            continue;
        };
        let at = micros(&local.created_at)?;
        for model in detail.unique_models() {
            by_tokens
                .entry(Signature { model, tokens })
                .or_default()
                .push((at, local.id));
        }
    }
    let mut late = Late::default();
    let mut found = Vec::new();
    let mut uses: HashMap<i64, u32> = HashMap::new();
    for r in left {
        let at = micros(&r.created_at)?;
        let ids: Vec<i64> = by_tokens
            .get(&Signature {
                model: &r.model,
                tokens: r.tokens(),
            })
            .into_iter()
            .flatten()
            .filter(|(logged, _)| (at..=at + LATE * 1_000_000).contains(logged))
            .map(|(_, id)| *id)
            .collect();
        for id in &ids {
            *uses.entry(*id).or_default() += 1;
        }
        if !ids.is_empty() {
            late.local.insert(r.row);
            found.push((r.row, ids));
        }
    }
    for (row, ids) in found {
        if let [id] = ids[..]
            && uses[&id] == 1
            && missing.contains(&row)
        {
            late.pairs.insert(row, id);
        }
    }
    Ok(late)
}

/// Requests whose user is known, by the lengths that link one to the next.
#[derive(Default)]
pub(super) struct Conversations {
    by_context: HashMap<i64, Vec<(i64, i64)>>,
    by_cache_read: HashMap<i64, Vec<(i64, i64)>>,
}

impl Conversations {
    pub fn add_local(&mut self, local: &UsageRow, detail: &RequestDetail) -> Result<()> {
        if let Some(tokens) = detail.tokens()
            && detail.unique_models().any(|m| MODELS.contains(&m))
        {
            self.add(&local.created_at, local.user_id, tokens)?;
        }
        Ok(())
    }

    pub fn add_record(&mut self, r: &BillRow, user: i64) -> Result<()> {
        if MODELS.contains(&r.model.as_str()) {
            self.add(&r.created_at, user, r.tokens())?;
        }
        Ok(())
    }

    fn add(&mut self, at: &str, user: i64, tokens: [i64; 4]) -> Result<()> {
        let [input, _, read, creation] = tokens;
        let context = input + read + creation;
        if context >= MIN_CONTEXT {
            let at = second(at)?;
            self.by_context.entry(context).or_default().push((at, user));
            self.by_cache_read.entry(read).or_default().push((at, user));
        }
        Ok(())
    }

    /// The only user with a request that `r` repeats, continues or is continued by.
    fn user(&self, r: &BillRow) -> Result<Option<i64>> {
        let [input, _, read, creation] = r.tokens();
        let context = input + read + creation;
        let at = second(&r.created_at)?;
        let mut users = BTreeSet::new();
        for (known, key, from, to) in [
            // The same request again.
            (&self.by_context, context, at - CLUE_SPAN, at + CLUE_SPAN),
            // The request before it.
            (&self.by_context, read + UNCACHED, at - CLUE_SPAN, at),
            // The request after it.
            (&self.by_cache_read, context - UNCACHED, at, at + CLUE_SPAN),
        ] {
            users.extend(
                known
                    .get(&key)
                    .into_iter()
                    .flatten()
                    .filter(|(near, _)| (from..=to).contains(near))
                    .map(|(_, user)| *user),
            );
        }
        Ok(if users.len() == 1 {
            users.pop_first()
        } else {
            None
        })
    }

    /// The users of deductions that belong to one user's conversation. A deduction
    /// placed this way helps to place the next. The last minute before `end` is
    /// left alone: a local record may still come for it, in the next cycle.
    pub fn place(mut self, left: &[&BillRow], end: &str) -> Result<BTreeMap<i64, i64>> {
        let last = shift(end, -LATE)?;
        let mut open = Vec::new();
        for r in left {
            let [input, _, read, creation] = r.tokens();
            if MODELS.contains(&r.model.as_str())
                && input + read + creation >= MIN_CONTEXT
                && r.created_at.as_str() < last.as_str()
            {
                open.push(*r);
            }
        }
        let mut placed = BTreeMap::new();
        loop {
            let mut found = Vec::new();
            for r in &open {
                if let Some(user) = self.user(r)? {
                    found.push((*r, user));
                }
            }
            if found.is_empty() {
                return Ok(placed);
            }
            for (r, user) in found {
                self.add_record(r, user)?;
                placed.insert(r.row, user);
            }
            open.retain(|r| !placed.contains_key(&r.row));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODEL: &str = MODELS[0];
    const END: &str = "2026-01-02T00:00:00.000000+00:00";

    /// So many seconds after 2026-01-01T12:00:00Z.
    fn at(seconds: i64) -> String {
        shift("2026-01-01T12:00:00.000000+00:00", seconds).unwrap()
    }

    /// Tokens are input, output, cache read, cache creation.
    fn record(row: i64, seconds: i64, model: &str, tokens: [i64; 4]) -> BillRow {
        BillRow {
            amount: "1".into(),
            cache_creation_tokens: tokens[3],
            cache_read_tokens: tokens[2],
            created_at: at(seconds),
            input_tokens: tokens[0],
            model: model.into(),
            output_tokens: tokens[1],
            request_id: format!("upstream-{row}"),
            row,
        }
    }

    fn local(
        id: i64,
        user: i64,
        seconds: i64,
        model: &str,
        tokens: [i64; 4],
    ) -> (UsageRow, RequestDetail) {
        (
            UsageRow {
                id,
                account_id: 1,
                root_id: 1,
                user_id: user,
                amount: "1".into(),
                created_at: at(seconds),
            },
            RequestDetail {
                model: Some(model.into()),
                input_tokens: Some(tokens[0]),
                output_tokens: Some(tokens[1]),
                cache_read_tokens: Some(tokens[2]),
                cache_creation_tokens: Some(tokens[3]),
                ..Default::default()
            },
        )
    }

    fn pairs(
        records: &[BillRow],
        locals: &[(UsageRow, RequestDetail)],
    ) -> (Vec<(i64, i64)>, usize) {
        let details = locals.iter().map(|(u, d)| (u.id, d.clone())).collect();
        let left: Vec<_> = records.iter().collect();
        let missing = records.iter().map(|r| r.row).filter(|r| *r < 90).collect();
        let usage: Vec<_> = locals.iter().map(|(u, _)| u).collect();
        let late = pair_late(&left, &missing, &usage, &details).unwrap();
        (late.pairs.into_iter().collect(), late.local.len())
    }

    #[test]
    fn a_record_logged_within_a_minute_is_paired_when_both_sides_are_alone() {
        let same = [10, 20, 30, 0];
        let one = |seconds| {
            pairs(
                &[record(1, 0, "a", same)],
                &[local(7, 1, seconds, "a", same)],
            )
        };
        assert_eq!(one(26), (vec![(1, 7)], 1));
        assert_eq!(one(60), (vec![(1, 7)], 1));
        assert_eq!(one(61), (vec![], 0));
        assert_eq!(
            one(-1),
            (vec![], 0),
            "nothing is logged ahead of its charge"
        );

        let mut barely = local(7, 1, 60, "a", same);
        barely.0.created_at = barely.0.created_at.replace(".000000", ".500000");
        assert_eq!(pairs(&[record(1, 0, "a", same)], &[barely]), (vec![], 0));

        let other = |model, tokens| {
            pairs(
                &[record(1, 0, "a", same)],
                &[local(7, 1, 20, model, tokens)],
            )
        };
        assert_eq!(other("b", same), (vec![], 0));
        assert_eq!(other("a", [10, 21, 30, 0]), (vec![], 0));
        assert_eq!(
            pairs(
                &[record(1, 0, "a", [0; 4])],
                &[local(7, 1, 20, "a", [0; 4])]
            ),
            (vec![], 0),
            "nothing tells empty requests apart"
        );

        // Two local records, or two deductions, one of which had candidates before.
        let twice = [local(7, 1, 20, "a", same), local(8, 1, 40, "a", same)];
        assert_eq!(pairs(&[record(1, 0, "a", same)], &twice), (vec![], 1));
        let rivals = [record(1, 0, "a", same), record(90, 18, "a", same)];
        assert_eq!(pairs(&rivals, &twice[..1]), (vec![], 2));
    }

    fn place(known: &[(UsageRow, RequestDetail)], left: &[BillRow]) -> Vec<(i64, i64)> {
        let mut conversations = Conversations::default();
        for (usage, detail) in known {
            conversations.add_local(usage, detail).unwrap();
        }
        let left: Vec<_> = left.iter().collect();
        conversations
            .place(&left, END)
            .unwrap()
            .into_iter()
            .collect()
    }

    #[test]
    fn a_deduction_joins_the_one_conversation_its_context_fits() {
        // A context of 50,000 tokens at 12:00:00.
        let known = [local(1, 7, 0, MODEL, [2_000, 5, 48_000, 0])];
        let one = |seconds, tokens| place(&known, &[record(1, seconds, MODEL, tokens)]);
        let user = vec![(1, 7)];
        let none = vec![];
        // The same request again, before or after, however much was cached.
        assert_eq!(one(300, [50_000, 9, 0, 0]), user);
        assert_eq!(one(-300, [1_000, 9, 40_000, 9_000]), user);
        assert_eq!(one(301, [50_000, 9, 0, 0]), none);
        assert_eq!(one(-301, [50_000, 9, 0, 0]), none);
        assert_eq!(one(10, [50_001, 9, 0, 0]), none, "close is not enough");
        // The next request reads all but the last tokens, and only a later one.
        assert_eq!(one(200, [900, 9, 49_997, 0]), user);
        assert_eq!(one(-200, [900, 9, 49_997, 0]), none);
        assert_eq!(one(200, [900, 9, 49_996, 0]), none);
        // The one before it left the context that this request read.
        assert_eq!(one(-200, [48_003, 9, 0, 0]), user);
        assert_eq!(one(200, [48_003, 9, 0, 0]), none);
    }

    #[test]
    fn a_placed_deduction_places_the_next_but_two_users_place_none() {
        let known = local(1, 7, 0, MODEL, [50_000, 5, 0, 0]);
        let chain = [
            record(1, 250, MODEL, [3, 5, 49_997, 10_000]),
            record(2, 500, MODEL, [1_000, 5, 59_997, 0]),
            record(3, 750, MODEL, [1_000, 5, 60_994, 0]),
        ];
        let known = [known];
        assert_eq!(place(&known, &chain), [(1, 7), (2, 7), (3, 7)]);
        assert_eq!(place(&known, &chain[1..]), []);

        let shared = [known[0].clone(), local(2, 8, 100, MODEL, [50_000, 5, 0, 0])];
        assert_eq!(place(&shared, &chain), []);
        let same_user = [known[0].clone(), local(2, 7, 100, MODEL, [50_000, 5, 0, 0])];
        assert_eq!(place(&same_user, &chain).len(), 3);
    }

    #[test]
    fn short_contexts_other_models_and_the_last_minute_are_left_alone() {
        let again = |model, tokens| {
            place(
                &[local(1, 7, 0, model, tokens)],
                &[record(1, 9, model, tokens)],
            )
        };
        assert_eq!(again(MODEL, [8_000, 5, 0, 0]), [(1, 7)]);
        assert_eq!(again(MODEL, [7_999, 5, 0, 0]), []);
        assert_eq!(again("another-model", [50_000, 5, 0, 0]), []);

        let day = 12 * 3600;
        let known = [local(1, 7, day - 90, MODEL, [50_000, 5, 0, 0])];
        let near = |seconds| {
            place(
                &known,
                &[record(1, day - seconds, MODEL, [50_000, 5, 0, 0])],
            )
        };
        assert_eq!(near(61), [(1, 7)]);
        assert_eq!(near(60), [], "its local record may still come");
    }
}
