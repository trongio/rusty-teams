//! Where call requests get their sign-in: an IC3 bearer for work accounts, the page's SkypeToken
//! for personal ones.

use chatsvc::personal::calling::send_call_request;
use session::{ApiResponse, Request, RequestTrace, Session};

use crate::call::CallSpec;
use crate::error::{Error, Result};
use crate::relay::ic3_scope;
use crate::signaling::{Callee, ECHO_BOT_MRI};

pub(crate) async fn send(
    session: &Session,
    request: Request,
    trace: Option<&RequestTrace>,
) -> Result<ApiResponse> {
    if session.is_personal() {
        return send_call_request(session, &request)
            .await
            .map_err(|error| Error::Signaling(error.to_string()));
    }
    let requests = [request];
    let mut answers = match trace {
        Some(trace) => session.batch_traced(&requests, &ic3_scope(), trace).await?,
        None => session.batch(&requests, &ic3_scope()).await?,
    };
    Ok(answers.remove(0))
}

/// Refuses what only work accounts have, before a lookup for its token reloads the personal page.
pub(crate) fn work_only(session: &Session) -> Result<()> {
    if session.is_personal() {
        return Err(Error::Signaling("not for personal accounts".into()));
    }
    Ok(())
}

/// A personal account reaches people and the Echo bot by a direct invitation. A chat member's id
/// may belong to an old Skype name, which has another MRI.
pub(crate) async fn personal_spec(session: &Session, spec: CallSpec) -> CallSpec {
    match spec {
        CallSpec::Echo => CallSpec::People {
            callees: vec![Callee {
                mri: ECHO_BOT_MRI.to_owned(),
                display_name: String::new(),
            }],
            thread_id: String::new(),
        },
        CallSpec::People {
            mut callees,
            thread_id,
        } => {
            // The member list has the exact account of each person, so a call never reaches someone
            // else with the same name.
            if !thread_id.is_empty() {
                learn_members(session, &thread_id).await;
            }
            let mris: Vec<String> = callees.iter().map(|callee| callee.mri.clone()).collect();
            let found = chatsvc::personal::account_mris(session, &mris).await;
            for (callee, mri) in callees.iter_mut().zip(found) {
                callee.mri = mri;
            }
            CallSpec::People { callees, thread_id }
        }
        meeting => meeting,
    }
}

async fn learn_members(session: &Session, thread_id: &str) {
    let transport = chatsvc::personal::PersonalCookieTransport::new(session);
    let Ok(thread) = chatsvc::personal::fetch_thread(&transport, thread_id).await else {
        return;
    };
    for member in thread["members"].as_array().into_iter().flatten() {
        if let Some(mri) = member["id"].as_str() {
            chatsvc::personal::remember_mri(mri);
        }
    }
}

/// The bare user id the chats and the directory use for an account's MRI. Bots, phone numbers and
/// anonymous guests have none.
pub fn user_id_of(mri: &str) -> Option<&str> {
    ["8:orgid:", "8:live:", "8:"]
        .iter()
        .find_map(|prefix| mri.strip_prefix(prefix))
        .filter(|id| !id.is_empty() && !id.contains(':'))
}

#[cfg(test)]
mod tests {
    use super::user_id_of;

    #[test]
    fn accounts_have_a_user_id_and_guests_do_not() {
        assert_eq!(user_id_of("8:orgid:abc"), Some("abc"));
        assert_eq!(user_id_of("8:live:.cid.1"), Some(".cid.1"));
        assert_eq!(user_id_of("8:old.skype"), Some("old.skype"));
        for mri in ["28:bot", "4:+41000", "8:teamsvisitor:x", "8:"] {
            assert_eq!(user_id_of(mri), None, "{mri}");
        }
    }
}
