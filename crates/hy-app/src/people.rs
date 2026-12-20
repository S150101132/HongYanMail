//! 通讯录、收件人组、收信规则与自动回复的分派（原 backend 的同名方法）。

use crate::{Account, App, Args, guard, invalid, to_value};
use hy_core::error::AppResult;
use hy_mail::groups::MemberInput;
use hy_mail::manage::Own;
use hy_protocol::settings::{AutoReply, RuleInput};
use serde_json::{Map, Value, json};

const PEOPLE_METHODS: [&str; 25] = [
    "directory",
    "members",
    "person",
    "findPeople",
    "suggest",
    "personalContacts",
    "contactCompanies",
    "contactsScan",
    "renameContactCompany",
    "setContactHidden",
    "recipientGroups",
    "saveRecipientGroup",
    "deleteRecipientGroup",
    "applyRecipientGroups",
    "messageRecipients",
    "rules",
    "saveRule",
    "setRuleEnabled",
    "deleteRule",
    "moveRule",
    "ruleMatches",
    "applyRule",
    "undoRuleApply",
    "autoReply",
    "setAutoReply",
];

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn rule_id(params: &Map<String, Value>) -> AppResult<Value> {
    params.get("rule_id").filter(|v| !v.is_null()).cloned().ok_or_else(invalid)
}

impl App {
    fn rules_value(rules: Vec<hy_protocol::settings::RuleView>) -> AppResult<Value> {
        Ok(json!({"rules": to_value(rules)?}))
    }

    fn with_folders(account: &Account, value: impl serde::Serialize) -> AppResult<Value> {
        let mut out = to_value(value)?;
        out["folders"] = to_value(account.mail.folders(false)?)?;
        Ok(out)
    }

    /// 通讯录、收件人组、规则；不是这类方法时 None。
    pub(crate) fn people_action(&self, method: &str, params: &Map<String, Value>) -> AppResult<Option<Value>> {
        if !PEOPLE_METHODS.contains(&method) {
            return Ok(None);
        }
        let a = Args(params);
        let account = self.account()?;
        let account = &*account;
        let (addresses, domains) = self.own(account);
        let own = Own { addresses: &addresses, internal_domains: &domains };
        let contacts = &account.contacts;
        let rules = &account.rules;
        let value = match method {
            "directory" => {
                let stale = contacts.directory(a.bool_or("refresh", false)?)?;
                json!({"tree": to_value(stale.data)?, "at": stale.at, "cached": stale.cached})
            }
            "members" => to_value(contacts.members(a.str_or("dn", "")?.as_str(), a.bool_or("refresh", false)?)?)?,
            "person" => Value::Object(contacts.person(&a.str_or("email", "")?, a.bool_or("refresh", false)?)?),
            "findPeople" => to_value(contacts.find_people(&a.str_or("query", "")?)?)?,
            "suggest" => {
                let limit = usize::try_from(a.int_or("limit", 8)?).unwrap_or(0);
                to_value(contacts.suggest(&a.str_or("query", "")?, limit, &own))?
            }
            "personalContacts" => to_value(contacts.personal_contacts(a.bool_or("refresh", false)?, &own))?,
            "contactsScan" => json!({"done": contacts.scan_step()?}),
            "contactCompanies" => {
                // 只有域名离开这台电脑；一次一批。
                let domains: Vec<String> =
                    contacts.personal_contacts(false, &own).unknown.into_iter().take(hy_ai::companies::BATCH).collect();
                if domains.is_empty() {
                    return Ok(Some(json!({"found": 0})));
                }
                let messages = hy_ai::companies::build_messages(&domains);
                let content = self.ai_call(&messages, hy_ai::companies::COMPANY_TOKENS, true)?;
                let found = hy_ai::companies::parse(&content, &domains);
                let count = found.len();
                let mut merged: Map<String, Value> = found.into_iter().map(|(k, v)| (k, json!(v))).collect();
                // 期间用户改过的名字为准。
                let kept: Map<String, Value> = account.cache.get("contactCompanies").unwrap_or_default();
                merged.extend(kept);
                account.cache.set("contactCompanies", &Value::Object(merged)).map_err(|_| crate::stored())?;
                json!({"found": count})
            }
            "renameContactCompany" => {
                to_value(contacts.rename_company(&strings(params.get("domains")), &a.str_or("company", "")?, &own)?)?
            }
            "setContactHidden" => {
                to_value(contacts.set_hidden(&a.str_or("email", "")?, a.bool_or("hidden", true)?, &own)?)?
            }
            "recipientGroups" => to_value(account.mail.recipient_groups())?,
            "saveRecipientGroup" => {
                let value = a.object("value")?;
                let id = value.get("id").and_then(Value::as_str);
                let name = value.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
                let input: Vec<MemberInput> = value
                    .get("members")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|m| match m {
                        Value::Object(_) => serde_json::from_value(m.clone()).unwrap_or_default(),
                        other => MemberInput {
                            email: other.as_str().unwrap_or_default().to_owned(),
                            ..MemberInput::default()
                        },
                    })
                    .collect();
                to_value(account.mail.save_recipient_group(id, &name, &input)?)?
            }
            "deleteRecipientGroup" => to_value(account.mail.delete_recipient_group(&a.str_or("group_id", "")?)?)?,
            "applyRecipientGroups" => {
                let list = |k: &str| strings(params.get(k));
                to_value(account.mail.apply_recipient_groups(
                    &list("group_ids"),
                    &list("to"),
                    &list("cc"),
                    &list("bcc"),
                )?)?
            }
            "messageRecipients" => {
                to_value(account.mail.message_recipients(a.str("mid")?, &guard(&account.identity).0)?)?
            }
            "rules" => Self::rules_value(rules.rules()?)?,
            "saveRule" => {
                let rule = a.object("rule")?;
                let input: RuleInput = serde_json::from_value(Value::Object(rule.clone())).map_err(|_| invalid())?;
                let (list, saved) = rules.save(&input, rule.get("id").filter(|v| !v.is_null()))?;
                let mut out = Self::rules_value(list)?;
                out["saved"] = saved;
                out
            }
            "setRuleEnabled" => Self::rules_value(rules.set_enabled(&rule_id(params)?, a.bool_or("enabled", true)?)?)?,
            "deleteRule" => Self::rules_value(rules.delete(&rule_id(params)?)?)?,
            "moveRule" => {
                let step = i32::try_from(a.int_or("step", 0)?).map_err(|_| invalid())?;
                Self::rules_value(rules.move_rule(&rule_id(params)?, step)?)?
            }
            "ruleMatches" => to_value(rules.matches(&rule_id(params)?, a.int_or("limit", 5)?)?)?,
            "applyRule" => Self::with_folders(account, rules.apply(&rule_id(params)?)?)?,
            "undoRuleApply" => Self::with_folders(account, json!({"restored": rules.undo_apply()?.done}))?,
            "autoReply" => to_value(rules.auto_reply()?)?,
            "setAutoReply" => {
                let view: AutoReply =
                    serde_json::from_value(Value::Object(a.object("values")?.clone())).map_err(|_| invalid())?;
                to_value(rules.set_auto_reply(&view)?)?
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}
