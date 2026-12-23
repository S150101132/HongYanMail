//! 错误码：鸿雁唯一的错误词表。
//!
//! 界面上出现的每一句错误文字都只能由这里的代码选出。异常文字、服务器响应、地址和邮件内容
//! 永远不会穿过这一层（原 `errors.py` + `ui/messages.py`，K4）。新增错误只改这一个表。

use serde::{Serialize, Serializer};
use std::fmt;

macro_rules! error_codes {
    ($($variant:ident = $code:literal => $zh:literal, $en:literal,)*) => {
        /// 固定错误码。字符串形式与页面、测试和旧数据中的代码一一对应。
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum ErrorCode { $($variant,)* Internal }

        impl ErrorCode {
            /// 全部代码（含 `INTERNAL_ERROR`），供契约测试和防回归检查使用。
            pub const ALL: &'static [ErrorCode] = &[$(ErrorCode::$variant,)* ErrorCode::Internal];

            /// 线上形式，例如 `"NETWORK_ERROR"`。
            pub const fn as_str(self) -> &'static str {
                match self { $(ErrorCode::$variant => $code,)* ErrorCode::Internal => "INTERNAL_ERROR" }
            }

            /// 给用户看的说明（当前语言）；`INTERNAL_ERROR` 用通用说明。
            pub fn text(self) -> &'static str {
                self.text_in(crate::i18n::current())
            }

            /// 指定语言的说明。
            pub const fn text_in(self, lang: crate::i18n::Lang) -> &'static str {
                match lang {
                    crate::i18n::Lang::Zh => match self { $(ErrorCode::$variant => $zh,)* ErrorCode::Internal => GENERIC },
                    crate::i18n::Lang::En => match self { $(ErrorCode::$variant => $en,)* ErrorCode::Internal => GENERIC_EN },
                }
            }

            /// 线上形式 → 代码；不认识的返回 `None`。
            pub fn parse(code: &str) -> Option<Self> {
                match code { $($code => Some(ErrorCode::$variant),)* "INTERNAL_ERROR" => Some(ErrorCode::Internal), _ => None }
            }
        }
    };
}

/// 没有专门说明的代码显示的文字。
pub const GENERIC: &str = "操作未完成。请检查连接或稍后重试，本应用不会自动重发邮件。";
pub const GENERIC_EN: &str =
    "The action did not finish. Check the connection or try again later; Hongyan never resends mail automatically.";

error_codes! {
    LocalStorageUnavailable = "LOCAL_STORAGE_UNAVAILABLE" => "无法访问本机草稿或发送记录。请关闭程序，从文件资源管理器重新启动鸿雁；本机保存和发送需要该目录的访问权限。", "Local drafts and send records cannot be accessed. Close Hongyan and start it again from File Explorer; saving and sending need access to that folder.",
    CacheLocked = "CACHE_LOCKED" => "本机邮件缓存解不开：它的密钥丢失了，或者是另一个 Windows 用户建的。", "The mail cache on this computer cannot be unlocked: its key is missing, or another Windows user created it.",
    UnsupportedLogin = "UNSUPPORTED_LOGIN" => "服务器未返回受支持的登录表单，请确认服务器地址，或稍后重试。", "The server did not return a supported sign-in form. Check the server address or try again later.",
    AttachmentUnavailable = "ATTACHMENT_UNAVAILABLE" => "无法读取所选附件，请检查文件和权限。", "The selected attachment cannot be read. Check the file and its permissions.",
    InvalidAttachment = "INVALID_ATTACHMENT" => "附件名称或类型无效，未上传。", "The attachment name or type is not valid. It was not uploaded.",
    AttachmentTooLarge = "ATTACHMENT_TOO_LARGE" => "最多 20 个附件，单个不超过 10 MB，总计不超过 20 MB。", "Up to 20 attachments, each no larger than 10 MB and 20 MB in total.",
    AttachmentUploadFailed = "ATTACHMENT_UPLOAD_FAILED" => "附件上传未完整确认，邮件未提交。请检查后重试。", "The attachment upload was not fully confirmed, so the message was not submitted. Check and try again.",
    InvalidSearch = "INVALID_SEARCH" => "请输入 1 至 1000 个字符的搜索内容，或至少选择一个有效的筛选条件。", "Enter 1 to 1000 characters to search for, or choose at least one valid filter.",
    InvalidContact = "INVALID_CONTACT" => "无法读取这个部门的联系人，请重新选择部门。", "Contacts in this department could not be loaded. Choose the department again.",
    InvalidMailAction = "INVALID_MAIL_ACTION" => "无法完成这项邮件操作，邮件没有改动。请刷新后重试。", "That mail action could not be completed and nothing was changed. Refresh and try again.",
    MailUpdateUnconfirmed = "MAIL_UPDATE_UNCONFIRMED" => "邮件状态更新结果未确认，请刷新核对后再操作。", "The server did not confirm the change. Refresh and check before trying again.",
    ReplySourceRequired = "REPLY_SOURCE_REQUIRED" => "这份回复缺少原邮件来源，请从原邮件重新发起回复。", "This reply has lost its original message. Start the reply again from the original message.",
    ReplySourceMismatch = "REPLY_SOURCE_MISMATCH" => "原邮件与草稿引用不一致，请从原邮件重新发起回复。", "The original message does not match the draft. Start the reply again from the original message.",
    NetworkError = "NETWORK_ERROR" => "网络连接失败，请检查网络后重试。", "Network connection failed. Check the network and try again.",
    TlsError = "TLS_ERROR" => "无法验证邮件服务器的安全证书，已停止连接。请检查网络、代理或本机时间。", "The mail server's security certificate could not be verified, so the connection was stopped. Check the network, proxy or this computer's clock.",
    AuthRejected = "AUTH_REJECTED" => "账号或密码被服务器拒绝。", "The server rejected the account or password.",
    AuthChallenge = "AUTH_CHALLENGE" => "服务器要求额外身份验证，当前版本暂不支持。请先在网页版完成验证或联系 IT。", "The server asks for additional verification, which this version does not support yet. Sign in on the web or contact IT.",
    NotAuthenticated = "NOT_AUTHENTICATED" => "尚未登录，请先登录再执行此操作。", "You are not signed in. Sign in first.",
    SessionExpired = "SESSION_EXPIRED" => "会话已失效，请重新登录。", "The session has expired. Sign in again.",
    ResponseIncompatible = "RESPONSE_INCOMPATIBLE" => "服务器返回了无法识别的数据，已停止处理。请稍后重试或联系 IT。", "The server returned data this version cannot read. Processing stopped; try again later or contact IT.",
    ParseFailed = "PARSE_FAILED" => "邮件正文无法解析，已保留摘要。", "The message body could not be parsed. The summary was kept.",
    MessageTooLarge = "MESSAGE_TOO_LARGE" => "邮件超过当前大小限制，已保留摘要并停止解析。", "The message exceeds the size limit. The summary was kept and parsing stopped.",
    DraftSaveFailed = "DRAFT_SAVE_FAILED" => "本机草稿保存失败：内容仍保留在窗口中，请勿关闭。", "The local draft could not be saved. The text is still in the window; do not close it.",
    StaleRevision = "STALE_REVISION" => "草稿版本已变化，请保留当前内容并重新保存。", "The draft has changed elsewhere. Keep your text and save again.",
    SendRejected = "SEND_REJECTED" => "服务器明确拒绝了这封邮件。", "The server refused this message.",
    SendOutcomeUnknown = "SEND_OUTCOME_UNKNOWN" => "发送结果待确认：请先核对已发送，本应用不会自动重发。", "The send result is unconfirmed. Check Sent first; Hongyan never resends automatically.",
    CertLocked = "CERT_LOCKED" => "此邮件需要证书：请先解锁本机证书。", "This message needs your certificate. Unlock your local certificate first.",
    CertUnlockFailed = "CERT_UNLOCK_FAILED" => "证书密码不正确或文件已损坏。", "The certificate password is wrong or the file is damaged.",
    CertFileUnavailable = "CERT_FILE_UNAVAILABLE" => "无法读取所选证书文件。", "The selected certificate file cannot be read.",
    CertFormatUnsupported = "CERT_FORMAT_UNSUPPORTED" => "这个证书文件的格式不受支持，未导入。请选择 .pfx 或 .p12 证书文件。", "This certificate file format is not supported and was not imported. Choose a .pfx or .p12 file.",
    CertKeyMismatch = "CERT_KEY_MISMATCH" => "证书与私钥不匹配。", "The certificate does not match the private key.",
    CertPrivateKeyMissing = "CERT_PRIVATE_KEY_MISSING" => "证书文件不包含私钥。", "The certificate file has no private key.",
    CertAlgorithmUnsupported = "CERT_ALGORITHM_UNSUPPORTED" => "证书算法不在当前支持的范围内。", "The certificate uses an algorithm that is not supported.",
    DecryptFailed = "DECRYPT_FAILED" => "解密失败：私钥与该加密邮件不匹配或内容已损坏。", "Decryption failed: the private key does not match this message, or the content is damaged.",
    UnsupportedEncryptionFormat = "UNSUPPORTED_ENCRYPTION_FORMAT" => "这封邮件使用了当前版本暂不支持的加密格式，无法解密，也不会按普通邮件显示。", "This message uses an encryption format this version does not support yet. It cannot be decrypted and was not shown as plain text.",
    EncryptedAlgorithmUnsupported = "ENCRYPTED_ALGORITHM_UNSUPPORTED" => "这封邮件使用了当前版本还不支持的加密方式，暂时无法解密。", "This message uses an encryption method this version does not support yet, so it cannot be decrypted.",
    RecipientCertMissing = "RECIPIENT_CERT_MISSING" => "缺少收件人证书，已阻止加密发送，不会降级为明文。", "A recipient's certificate is missing. Encrypted sending was blocked; it will not fall back to plain text.",
    RecipientCertExpired = "RECIPIENT_CERT_EXPIRED" => "收件人证书已过期，已阻止加密发送。", "A recipient's certificate has expired. Encrypted sending was blocked.",
    RecipientCertUsage = "RECIPIENT_CERT_USAGE" => "收件人证书用途不允许加密，已阻止发送。", "A recipient's certificate does not allow encryption. Sending was blocked.",
    RecipientCertUntrusted = "RECIPIENT_CERT_UNTRUSTED" => "收件人证书尚未由你明确信任，已阻止发送。", "You have not trusted a recipient's certificate yet. Sending was blocked.",
    EncryptionRequired = "ENCRYPTION_REQUIRED" => "无法确认收件人的加密证书，为保护邮件安全已阻止发送。", "Recipient encryption certificates could not be verified, so sending was blocked to keep the message protected.",
    EncryptedSubmissionUnverified = "ENCRYPTED_SUBMISSION_UNVERIFIED" => "加密邮件不能走明文发送通道，已阻止发送。", "Encrypted mail cannot go through the plain-text channel. Sending was blocked.",
    WriteDenied = "WRITE_DENIED" => "没有写入该位置的权限（可能被本机安全策略阻止），请换一个文件夹，例如鸿雁数据目录旁的文件夹或 D 盘。", "No permission to write there (possibly blocked by a security policy). Choose another folder, such as one next to Hongyan's data folder or on drive D.",
    OwnCertMissing = "OWN_CERT_MISSING" => "公司通讯录中没有你自己的加密证书，已发送的加密邮件将无法再打开，已阻止发送。", "Your own encryption certificate is not in the company directory, so you could not open the encrypted message later. Sending was blocked.",
    EncryptFailed = "ENCRYPT_FAILED" => "邮件加密失败，已阻止发送，不会以明文发出。", "Encryption failed. Sending was blocked and nothing was sent in plain text.",
    EncryptedTooLarge = "ENCRYPTED_TOO_LARGE" => "加密或签名后邮件超过 25 MB（附件编码后约增大三分之一），未发送。请把附件拆到几封邮件里，或关闭“加密发送”和“签名”后再发。", "After encryption or signing the message is over 25 MB (encoding adds about a third to attachments). It was not sent. Split the attachments across several messages, or turn off Encrypt and Sign.",
    SignFailed = "SIGN_FAILED" => "无法生成数字签名，已阻止发送，不会改为不签名发送。", "The digital signature could not be created. Sending was blocked; it will not be sent unsigned.",
    CertSignUsage = "CERT_SIGN_USAGE" => "个人证书的用途不允许数字签名，请关闭“签名”后发送。", "Your certificate does not allow digital signatures. Turn off Sign and send again.",
    InvalidSignedMessage = "INVALID_SIGNED_MESSAGE" => "邮件签名结构无法识别，无法验证签名。", "The signature structure is not recognized, so the signature cannot be verified.",
    SignCertAddressMismatch = "SIGN_CERT_ADDRESS_MISMATCH" => "个人证书上的邮箱与发件地址不一致，请关闭“签名”或改用证书上的地址发送。", "The address on your certificate differs from the sender address. Turn off Sign, or send from the address on the certificate.",
    CertFileTooLarge = "CERT_FILE_TOO_LARGE" => "证书文件超过大小限制，已停止处理。", "The certificate file is too large. Processing was stopped.",
    InvalidEncryptedMessage = "INVALID_ENCRYPTED_MESSAGE" => "加密邮件内容不完整或已损坏，无法解密。", "The encrypted message is incomplete or damaged and cannot be decrypted.",
    NestedCryptoUnsupported = "NESTED_CRYPTO_UNSUPPORTED" => "这封邮件经过了多层加密，当前版本暂不支持解密。", "This message uses nested encryption, which this version cannot decrypt yet.",
    InvalidRecipient = "INVALID_RECIPIENT" => "请填写有效的完整邮箱地址。", "Enter a valid, complete email address.",
    RecipientRequired = "RECIPIENT_REQUIRED" => "请填写至少一个有效收件人。", "Enter at least one valid recipient.",
    InvalidSubject = "INVALID_SUBJECT" => "主题不能包含换行。", "The subject cannot contain line breaks.",
    InvalidEncryptedPayload = "INVALID_ENCRYPTED_PAYLOAD" => "加密内容不完整或格式有误，已阻止发送，请重试。", "The encrypted content is incomplete or invalid. Sending was blocked; try again.",
    ReplyContractUnverified = "REPLY_CONTRACT_UNVERIFIED" => "这封回复缺少必要的原邮件信息，已阻止发送。请从原邮件重新点回复。", "This reply is missing required information from the original message, so sending was blocked. Start the reply again from the original message.",
    InvalidResponse = "INVALID_RESPONSE" => "服务器返回了无法识别的内容，已停止处理。请稍后重试。", "The server returned an unrecognized response. Processing stopped; try again later.",
    ResponseTooLarge = "RESPONSE_TOO_LARGE" => "服务器返回的内容过大，已停止处理。请缩小范围后重试。", "The server's response was too large, so processing stopped. Narrow the request and try again.",
    RpcRejected = "RPC_REJECTED" => "服务器拒绝了该请求。", "The server refused the request.",
    RpcNotAllowed = "RPC_NOT_ALLOWED" => "当前版本不支持这项操作，未提交到服务器。", "This version does not support that action; nothing was sent to the server.",
    MessageUnavailable = "MESSAGE_UNAVAILABLE" => "这封邮件的内容在服务器上不可用。", "This message's content is not available on the server.",
    InvalidPage = "INVALID_PAGE" => "无法加载这一页邮件，已停止加载。请刷新后重试。", "This page of mail could not be loaded. Refresh and try again.",
    UnsafeOrigin = "UNSAFE_ORIGIN" => "登录跳转到了其他网站，为保护账号密码已停止连接。请确认服务器地址正确。", "Sign-in redirected to another website, so the connection was stopped to protect your password. Check the server address.",
    InvalidLocalId = "INVALID_LOCAL_ID" => "找不到这份本机草稿，可能已被删除。", "This local draft could not be found; it may have been deleted.",
    ProtectionFailed = "PROTECTION_FAILED" => "本机加密保护失败，未保存明文。", "Local encryption failed. Nothing was saved in plain text.",
    UnprotectFailed = "UNPROTECT_FAILED" => "本机加密记录无法解开，已保留原记录。", "A local encrypted record cannot be opened. The original record was kept.",
    DpapiUnavailable = "DPAPI_UNAVAILABLE" => "Windows 的加密保护当前不可用，无法保存敏感信息。请稍后重试或重新登录 Windows。", "Windows encryption protection is not available, so sensitive data could not be saved. Try again later or sign in to Windows again.",
    SessionClosed = "SESSION_CLOSED" => "会话已关闭。", "The session is closed.",
    OperationNotAllowed = "OPERATION_NOT_ALLOWED" => "当前版本不支持该操作。", "This version does not support that action.",
    InvalidRequest = "INVALID_REQUEST" => "请求无效。", "The request is not valid.",
    DemoWriteDisabled = "DEMO_WRITE_DISABLED" => "演示模式不保存或发送邮件。", "Demo mode does not save or send mail.",
    InvalidSchedule = "INVALID_SCHEDULE" => "定时发送时间需在 1 分钟之后、一年以内，请重新选择。", "The scheduled time must be at least 1 minute from now and within a year. Choose again.",
    ScheduleEncryptedUnsupported = "SCHEDULE_ENCRYPTED_UNSUPPORTED" => "服务器不接受加密邮件的定时发送。可以立即加密发送，或取消定时；鸿雁不会改成明文发送。", "The server does not accept scheduled encrypted mail. Send it encrypted now, or cancel the schedule; Hongyan will not switch to plain text.",
    ScheduleZoneUnsupported = "SCHEDULE_ZONE_UNSUPPORTED" => "无法确定邮箱账号设置的时区，为避免发错时间，已停止定时发送。", "The mailbox time zone cannot be determined. Scheduling was stopped to avoid sending at the wrong time.",
    ScheduleUnconfirmed = "SCHEDULE_UNCONFIRMED" => "服务器没有确认已取消定时发送，请刷新草稿箱核对。", "The server did not confirm the cancellation. Refresh Drafts to check.",
    NotScheduled = "NOT_SCHEDULED" => "这封邮件不是定时邮件，或已经发出。", "This message is not scheduled, or it has already been sent.",
    RecallUnsupported = "RECALL_UNSUPPORTED" => "本邮箱未开放撤回功能（服务器策略），这封邮件无法撤回。", "Recall is not enabled for this mailbox (server policy). This message cannot be recalled.",
    RecallExpired = "RECALL_EXPIRED" => "邮件已超过可撤回的期限。", "The recall period for this message has passed.",
    RecallNotFound = "RECALL_NOT_FOUND" => "服务器上找不到这封邮件，无法撤回。", "The message cannot be found on the server, so it cannot be recalled.",
    RecallUnconfirmed = "RECALL_UNCONFIRMED" => "服务器没有返回撤回结果，请稍后在投递状态中核对，不要当作已撤回。", "The server returned no recall result. Check the delivery status later; do not assume it was recalled.",
    SignatureTooLarge = "SIGNATURE_TOO_LARGE" => "签名最多放 5 张图片，图片合计不超过 1 MB，文字不超过 2 万字。请缩小或删减后再保存。", "A signature can hold up to 5 images, 1 MB of images in total and 20,000 characters of text. Make it smaller before saving.",
    InvalidSignature = "INVALID_SIGNATURE" => "签名中有无法识别的图片，请删除后重新插入。", "The signature contains an image that cannot be recognized. Delete it and insert it again.",
    InvalidGroup = "INVALID_GROUP" => "收件人组需要 1 至 40 个字符的名称和 1 至 200 个有效邮箱地址。", "A recipient group needs a name of 1 to 40 characters and 1 to 200 valid addresses.",
    GroupLimit = "GROUP_LIMIT" => "最多保存 100 个收件人组，请先删除不用的组。", "Up to 100 recipient groups can be saved. Delete groups you no longer use first.",
    GroupExists = "GROUP_EXISTS" => "已有同名的收件人组，请换一个名称。", "A recipient group with this name already exists. Choose another name.",
    GroupNotFound = "GROUP_NOT_FOUND" => "这个收件人组已被删除。", "This recipient group has been deleted.",
    PrintFailed = "PRINT_FAILED" => "打印或导出 PDF 未完成，请重试或换一个保存位置。", "Printing or PDF export did not finish. Try again, or choose another location.",
    RecallLater = "RECALL_LATER" => "撤回需要等待更长时间，请稍后再试。", "Recall needs more time. Try again later.",
    DeliveryStatusExpired = "DELIVERY_STATUS_EXPIRED" => "投递记录只保留一段时间，这封邮件的记录已过期。", "Delivery records are kept for a limited time, and this message's record has expired.",
    SharedReadOnly = "SHARED_READ_ONLY" => "你对这个共享邮箱只有查看权限，不能更改邮件的状态或位置。", "You can only view this shared mailbox, so you cannot change the status or location of its mail.",
    SharedSendDenied = "SHARED_SEND_DENIED" => "你没有以这个共享邮箱身份发信的权限，请改用自己的地址发送。", "You may not send as this shared mailbox. Send from your own address instead.",
    SharedMoveOutside = "SHARED_MOVE_OUTSIDE" => "共享邮箱的邮件只能在该邮箱的文件夹之间移动。", "Mail in a shared mailbox can only be moved between that mailbox's folders.",
    InvalidRule = "INVALID_RULE" => "规则内容不完整或无效：请填写名称、至少一个条件和一个动作。", "The rule is incomplete or not valid: give it a name, at least one condition and one action.",
    RuleNotEditable = "RULE_NOT_EDITABLE" => "这条规则包含鸿雁暂不支持的条件或动作，请在网页版中修改；在这里可以启用、停用、排序或删除。", "This rule uses conditions or actions Hongyan does not support yet. Edit it in the web version; here you can enable, disable, reorder or delete it.",
    RuleNameExists = "RULE_NAME_EXISTS" => "已有同名的收信规则，请换一个名称。", "A rule with this name already exists. Choose another name.",
    RuleUnconfirmed = "RULE_UNCONFIRMED" => "服务器没有确认规则的修改，请刷新规则列表核对。", "The server did not confirm the rule change. Refresh the rule list to check.",
    RuleMatchUnverified = "RULE_MATCH_UNVERIFIED" => "服务器返回的匹配邮件与收件箱全部邮件一样多，无法确认是按这条规则筛选的，已停止执行。请在网页版核对规则。", "The server matched as many messages as the whole inbox, so the filter cannot be confirmed. Stopped. Check the rule in the web version.",
    RuleNotApplicable = "RULE_NOT_APPLICABLE" => "只有「移动到」「标为已读」「添加星标」动作的规则可以对已有邮件执行；转发不会对已有邮件执行。", "Only rules with Move to, Mark as read or Add star can run on existing mail; forwarding never runs on existing mail.",
    InvalidAutoreply = "INVALID_AUTOREPLY" => "自动回复设置无效：开启时需要填写回复内容和开始时间，结束时间不能早于开始时间。", "The automatic reply is not valid: when on, it needs a reply text and a start time, and the end time cannot be before the start.",
    AutoreplyEnded = "AUTOREPLY_ENDED" => "结束时间已经过去，请调整时间后再开启自动回复。", "The end time has passed. Adjust the time before turning on the automatic reply.",
    AutoreplyUnconfirmed = "AUTOREPLY_UNCONFIRMED" => "服务器没有确认自动回复的修改，请重新打开设置核对。", "The server did not confirm the automatic reply change. Reopen the settings to check.",
    InvalidTag = "INVALID_TAG" => "标签名称无效：最多 12 个汉字或 24 个字母，不能包含引号、斜杠和 % : * ? < > | = , ^ 等符号。", "The tag name is not valid: up to 12 Chinese characters or 24 letters, without quotes, slashes or symbols such as % : * ? < > | = , ^.",
    TagExists = "TAG_EXISTS" => "已有同名标签，请换一个名称。", "A tag with this name already exists. Choose another name.",
    TagLimit = "TAG_LIMIT" => "标签数量已达上限（100 个），请先删除不用的标签。", "The tag limit (100) is reached. Delete tags you no longer use first.",
    TagUnconfirmed = "TAG_UNCONFIRMED" => "服务器没有确认标签的修改，请刷新后核对。", "The server did not confirm the tag change. Refresh to check.",
    InviteUnavailable = "INVITE_UNAVAILABLE" => "服务器上找不到这封邀请对应的日程，无法在这里答复，请在网页版日历中处理。", "The event for this invitation cannot be found on the server. Reply from the calendar in the web version.",
    SharedUnavailable = "SHARED_UNAVAILABLE" => "无法打开这个共享邮箱，可能已不再与你共享。", "This shared mailbox cannot be opened. It may no longer be shared with you.",
    DraftEncryptedLocal = "DRAFT_ENCRYPTED_LOCAL" => "加密或签名邮件的草稿只保存在本机（已加密），不会以明文存到服务器草稿箱。", "Drafts of encrypted or signed mail are kept only on this computer (encrypted), never in plain text in the server's Drafts.",
    DraftSaveUnconfirmed = "DRAFT_SAVE_UNCONFIRMED" => "服务器没有确认草稿已保存，请稍后在草稿箱核对。本机草稿已保留。", "The server did not confirm the draft was saved. Check Drafts later; the local draft was kept.",
    DraftScheduled = "DRAFT_SCHEDULED" => "这是一封定时邮件，请先取消定时，再继续编辑。", "This is a scheduled message. Cancel the schedule before editing.",
    DraftUnavailable = "DRAFT_UNAVAILABLE" => "无法在这里编辑这份草稿：它属于共享邮箱，或已不在服务器草稿箱中。", "This draft cannot be edited here: it belongs to a shared mailbox, or it is no longer in the server's Drafts.",
    SendNotHeld = "SEND_NOT_HELD" => "这封邮件已经开始发送，无法撤销。", "This message has already started sending and cannot be undone.",
    EmlInvalid = "EML_INVALID" => "这个文件不是有效的邮件（.eml），无法打开。", "This file is not a valid message (.eml) and cannot be opened.",
    EmlTooLarge = "EML_TOO_LARGE" => "邮件文件超过 40 MB，无法打开。", "The message file is larger than 40 MB and cannot be opened.",
    CopyFailed = "COPY_FAILED" => "无法复制邮件：本机不允许写入临时文件夹。", "The message cannot be copied: writing to the temporary folder is not allowed.",
    EmlUnreadable = "EML_UNREADABLE" => "无法读取这个邮件文件：它可能已被移动、删除，或正被其他程序占用。", "The message file cannot be read. It may have been moved or deleted, or another program is using it.",
    InvalidFolder = "INVALID_FOLDER" => "找不到这个文件夹，请刷新后重试。", "This folder cannot be found. Refresh and try again.",
    InvalidFolderName = "INVALID_FOLDER_NAME" => "文件夹名称不能为空，最长 12 个汉字或 24 个字母，且不能包含 % ' \" \\ / : * ? < > | = , ^ 等字符。", "The folder name cannot be empty, is limited to 12 Chinese characters or 24 letters, and cannot contain characters such as % ' \" \\ / : * ? < > | = , ^.",
    FolderExists = "FOLDER_EXISTS" => "同一位置已有同名文件夹，请换一个名称。", "A folder with this name already exists here. Choose another name.",
    FolderDepthLimit = "FOLDER_DEPTH_LIMIT" => "文件夹最多只能嵌套 5 层。", "Folders can be nested at most 5 levels deep.",
    FolderHasChildren = "FOLDER_HAS_CHILDREN" => "这个文件夹下还有子文件夹，请先删除或移走子文件夹。", "This folder has subfolders. Delete or move them first.",
    FolderNotEmpty = "FOLDER_NOT_EMPTY" => "文件夹里还有邮件，未删除。请刷新后重试。", "The folder still contains mail, so it was not deleted. Refresh and try again.",
    SystemFolder = "SYSTEM_FOLDER" => "系统文件夹不能重命名或删除。", "System folders cannot be renamed or deleted.",
    PurgeNotAllowed = "PURGE_NOT_ALLOWED" => "只有「已删除」和「垃圾邮件」里的邮件可以彻底删除。", "Only mail in Deleted and Spam can be deleted permanently.",
    SpamNotAllowed = "SPAM_NOT_ALLOWED" => "这里的邮件不能举报为垃圾邮件。", "Mail here cannot be reported as spam.",
    InvalidSender = "INVALID_SENDER" => "请输入有效的邮箱地址，或 *@域名 表示整个域名。", "Enter a valid email address, or *@domain for a whole domain.",
    SenderIsSelf = "SENDER_IS_SELF" => "不能把自己的邮箱地址或本单位域名加入黑名单。", "Your own address and your organization's domain cannot be blocked.",
    SenderListLimit = "SENDER_LIST_LIMIT" => "名单最多 500 项，请先删除不用的条目。", "The list holds up to 500 entries. Delete entries you no longer use first.",
    PreviewUnavailable = "PREVIEW_UNAVAILABLE" => "这个附件不能在鸿雁里预览，请用系统中的程序打开。", "This attachment cannot be previewed in Hongyan. Open it with a program on your computer.",
    AttachmentBlocked = "ATTACHMENT_BLOCKED" => "这是程序或脚本文件，为安全起见不能从邮件直接打开。如确实需要，请先保存，确认来源可靠后再运行。", "This is a program or script, so for safety it cannot be opened straight from mail. If you need it, save it first and run it only once you trust the source.",
    AiNotConfigured = "AI_NOT_CONFIGURED" => "还没有设置 AI 助手，请在「设置 → AI 助手」中填写 API Key。", "The AI assistant is not set up. Enter an API key in Settings → AI assistant.",
    InvalidAiSettings = "INVALID_AI_SETTINGS" => "AI 设置无效：接口地址须以 https:// 开头；模型名称和 API Key 不能包含空格或中文。", "The AI settings are not valid: the endpoint must start with https://, and the model name and API key cannot contain spaces or Chinese characters.",
    AiNotFound = "AI_NOT_FOUND" => "AI 接口地址或模型名称不正确，服务器上没有找到对应的接口。", "The AI endpoint or model name is wrong; the server has no such endpoint.",
    AiAuthFailed = "AI_AUTH_FAILED" => "API Key 无效或已停用，请在「设置 → AI 助手」中重新填写。", "The API key is invalid or disabled. Enter it again in Settings → AI assistant.",
    AiQuota = "AI_QUOTA" => "AI 服务账户余额不足，请充值后再试。", "The AI service account has run out of credit. Top it up and try again.",
    AiRateLimited = "AI_RATE_LIMITED" => "AI 服务请求过于频繁，请稍后再试。", "Too many requests to the AI service. Try again later.",
    AiTimeout = "AI_TIMEOUT" => "AI 服务响应超时，请稍后再试。", "The AI service timed out. Try again later.",
    AiUnavailable = "AI_UNAVAILABLE" => "AI 服务暂时不可用，请稍后再试。", "The AI service is temporarily unavailable. Try again later.",
    AiContextTooLong = "AI_CONTEXT_TOO_LONG" => "邮件太长，超出了 AI 模型一次能处理的长度。", "The message is longer than the AI model can handle at once.",
    AiBadResponse = "AI_BAD_RESPONSE" => "AI 服务没有返回可用的结果，请重试。", "The AI service returned no usable result. Try again.",
    AiEncryptedConfirm = "AI_ENCRYPTED_CONFIRM" => "这是一封加密邮件，需要你确认后才会发送给 AI 服务。", "This is an encrypted message. It is sent to the AI service only after you confirm.",
    AiMailUnavailable = "AI_MAIL_UNAVAILABLE" => "这封邮件的正文还没有下载到本机，请先打开邮件再总结。", "This message's body has not been downloaded yet. Open the message before summarizing it.",
    InvalidQuestion = "INVALID_QUESTION" => "请输入要问的问题（不超过 500 字）。", "Enter a question (up to 500 characters).",
    AiCancelled = "AI_CANCELLED" => "已取消。", "Cancelled.",
    AiInvalidInput = "AI_INVALID_INPUT" => "没有可以交给 AI 处理的文字，或者请求无效。", "There is no text to give to the AI, or the request is not valid.",
    McpOff = "MCP_OFF" => "没有在「设置 → AI 助手」里打开「允许本机 AI 工具读取邮箱」。", "\"Allow local AI tools to read mail\" is not turned on in Settings → AI assistant.",
    AiTextTooLong = "AI_TEXT_TOO_LONG" => "文字太长（最多 8000 字），请分段处理。", "The text is too long (up to 8000 characters). Split it into parts.",
    AiNotAThread = "AI_NOT_A_THREAD" => "这封邮件不属于多封邮件的会话。", "This message is not part of a conversation with several messages.",
    AiPlanExpired = "AI_PLAN_EXPIRED" => "这个计划已过期或已被新的计划取代，请在对话里重新说一遍。", "This plan has expired or was replaced by a newer one. Ask again in the conversation.",
    AiPlanTooLarge = "AI_PLAN_TOO_LARGE" => "一次最多操作 200 封邮件，请缩小范围后再说一遍。", "Up to 200 messages can be handled at once. Narrow it down and ask again.",
    MemoryUnavailable = "MEMORY_UNAVAILABLE" => "无法打开本机的理解与记忆数据，邮件功能不受影响。", "The local understanding and memory data cannot be opened. Mail is not affected.",
    MemoryKeyMissing = "MEMORY_KEY_MISSING" => "本机的理解与记忆数据无法解密（密钥丢失或不匹配）。原文件已保留，没有新建空记录；邮件功能不受影响。", "The local understanding and memory data cannot be decrypted (the key is missing or does not match). The original file was kept and no empty one was created; mail is not affected.",
    MemoryInvalid = "MEMORY_INVALID" => "无效：项目名不超过 30 字，最多 60 个项目；修改后的事实不超过 80 字。", "Not valid: project names are up to 30 characters, with at most 60 projects; an edited fact is up to 80 characters.",
    MemoryNotFound = "MEMORY_NOT_FOUND" => "没有找到这个项目或这条记忆，可能已被合并或清除。", "This project or memory cannot be found. It may have been merged or cleared.",
    ProfileInvalid = "PROFILE_INVALID" => "无效：每条不超过 120 字；邮箱只能写在「人」这一组。", "Not valid: each entry is up to 120 characters, and email addresses belong only in the People group.",
    ProfileFull = "PROFILE_FULL" => "「关于我」最多 80 条，请先删掉一些不再需要的。", "About me holds up to 80 entries. Delete some you no longer need first.",
    NoteInvalid = "NOTE_INVALID" => "无效：标题不超过 40 字，文件夹 20 字，说明 60 字；域名、邮箱要写完整，关键词至少 3 个字，每类最多 20 个。也可能这份资料或这处改动已经不在了。", "Not valid: titles are up to 40 characters, folders 20 and descriptions 60; domains and addresses must be complete, keywords at least 3 characters, up to 20 of each kind. The note or the change may also no longer exist.",
    NoteFull = "NOTE_FULL" => "放不下：一份资料正文最多 4000 字，资料最多 60 份（已归档的不算）。", "No room: a note holds up to 4000 characters, and up to 60 notes (archived ones do not count).",
    NoteExport = "NOTE_EXPORT" => "无法导出：这个位置不能写入，请换一个文件夹。", "Cannot export: that location is not writable. Choose another folder.",
    NoteImport = "NOTE_IMPORT" => "无法导入：请选择不超过 64 KB 的 .md 或 .txt 文本文件，第一行是标题。", "Cannot import: choose a .md or .txt text file of up to 64 KB whose first line is the title.",
    ProfileReference = "PROFILE_REFERENCE" => "无法读取这个参考资料：请选择不超过 400 KB 的 .md 或 .txt 文本文件。", "This reference cannot be read: choose a .md or .txt text file of up to 400 KB.",
    TaskRelationCycle = "TASK_RELATION_CYCLE" => "任务关系不能成环：上级任务或前置任务最终又指回了这条任务。", "Task relations cannot form a loop: a parent or prerequisite eventually points back to this task.",
    UnderstandInvalid = "UNDERSTAND_INVALID" => "设置无效：请检查文件夹、发件人（邮箱地址或 @域名）和关键字（不超过 20 字）。", "The settings are not valid: check the folders, senders (an address or @domain) and keywords (up to 20 characters).",
    UnderstandNotFound = "UNDERSTAND_NOT_FOUND" => "这封邮件还没有理解结果。", "This message has not been understood yet.",
    UnderstandRuleLimit = "UNDERSTAND_RULE_LIMIT" => "规则已达上限（300 条），请先在「设置 → AI 助手」中删除不用的规则。", "The rule limit (300) is reached. Delete rules you no longer use in Settings → AI assistant first.",
    ArchiveNotFound = "ARCHIVE_NOT_FOUND" => "找不到本地存档：请在「设置 → 本地存档」中选择官方客户端的邮箱文件夹（其中应有 archmails 文件夹）。", "No local archive found. In Settings → Local archive, choose the official client's mailbox folder (it contains an archmails folder).",
    ArchiveUnsupported = "ARCHIVE_UNSUPPORTED" => "本地存档的格式无法识别，已跳过。", "The local archive's format is not recognized. It was skipped.",
    ArchiveChanged = "ARCHIVE_CHANGED" => "本地存档已被官方客户端修改，请在「设置 → 本地存档」中重新扫描。", "The official client has changed the local archive. Scan again in Settings → Local archive.",
    ArchiveScanning = "ARCHIVE_SCANNING" => "正在扫描本地存档，请稍候。", "The local archive is being scanned. Please wait.",
    ArchivePstNotFound = "ARCHIVE_PST_NOT_FOUND" => "找不到 Outlook 数据文件：请在「设置 → 本地存档」中选择一个 .pst 文件。", "Outlook data file not found. Choose a .pst file in Settings → Local archive.",
    TaskNotFound = "TASK_NOT_FOUND" => "找不到这条任务，请刷新任务列表。", "This task cannot be found. Refresh the task list.",
    InvalidTaskCommand = "INVALID_TASK_COMMAND" => "请用一句话说明要对任务做什么（不超过 1000 字）。", "Say in one sentence what to do with the task (up to 1000 characters).",
    TaskMailLimit = "TASK_MAIL_LIMIT" => "一次最多选择 5 封邮件转为任务。", "Up to 5 messages can be turned into tasks at once.",
    WeeklyInvalid = "WEEKLY_INVALID" => "周报内容格式有误，请重新打开周报后再试。", "The weekly report is not in the right format. Reopen it and try again.",
    WeeklyWeekChanged = "WEEKLY_WEEK_CHANGED" => "已进入新的一周，请重新打开周报。", "A new week has started. Reopen the weekly report.",
    TaskUndoUnavailable = "TASK_UNDO_UNAVAILABLE" => "这一步不能撤销：可能已经撤销过，或者它改的内容之后都已被改动；新建的任务不能撤销，可以取消任务。", "This step cannot be undone: it may already be undone, or what it changed has been changed again since. New tasks cannot be undone; cancel the task instead.",
    TaskInvalid = "TASK_INVALID" => "任务内容无效：请检查必填项，日期须为真实日期（年-月-日）。", "The task is not valid: check the required fields; dates must be real dates (year-month-day).",
    TaskStatusInvalid = "TASK_STATUS_INVALID" => "不能这样改状态：完成和取消请用「标记完成」「取消任务」，已归档的任务请用「重新打开」。", "The status cannot change this way: use Mark done or Cancel task to finish or cancel, and Reopen for archived tasks.",
    TaskBlockerRequired = "TASK_BLOCKER_REQUIRED" => "改为「受阻」时请填写阻塞与依赖。", "Fill in the blocker and dependency when setting Blocked.",
    TaskReasonRequired = "TASK_REASON_REQUIRED" => "请填写原因。", "Fill in the reason.",
    TaskPlanRef = "TASK_PLAN_REF" => "这项操作依赖计划里的新任务，新任务没有建立，所以没有执行。", "This step depends on a new task from the plan, which was not created, so it did not run.",
    TaskConflict = "TASK_CONFLICT" => "这条任务刚刚被修改过，请重新打开后再改。", "This task was just changed. Reopen it before editing.",
    TaskVerifyFailed = "TASK_VERIFY_FAILED" => "保存后的核验没有通过，请重新打开任务中心查看；详情已记入错误日志。", "The check after saving failed. Reopen the task center to look; details are in the error log.",
    TaskNotImported = "TASK_NOT_IMPORTED" => "还没有导入任务：请先在「设置 → 任务中心」中从任务文件夹导入。", "No tasks imported yet. Import them from the task folder in Settings → Task center first.",
    TaskFolderInvalid = "TASK_FOLDER_INVALID" => "任务文件夹里找不到 未完成任务.xlsx 和 已完成任务.xlsx（恢复时还需要 任务数据.json）。", "The task folder does not contain 未完成任务.xlsx and 已完成任务.xlsx (restoring also needs 任务数据.json).",
    TaskFolderLive = "TASK_FOLDER_LIVE" => "正式使用期间不能更换任务文件夹；请先「停用正式模式」。", "The task folder cannot be changed while in live use. Turn off live mode first.",
    TaskImportLayout = "TASK_IMPORT_LAYOUT" => "工作簿的工作表名称或第 4 行表头与任务表不一致，未导入。", "The workbook's sheet names or row-4 headers differ from the task sheet. Nothing was imported.",
    TaskImportDuplicate = "TASK_IMPORT_DUPLICATE" => "工作簿里有重复的任务编号，未导入。", "The workbook has duplicate task numbers. Nothing was imported.",
    TaskImportInvalid = "TASK_IMPORT_INVALID" => "工作簿无法完整读取，或有状态与所在工作表不符的任务，未导入。", "The workbook cannot be read completely, or a task's status does not match its sheet. Nothing was imported.",
    TaskRoundtripFailed = "TASK_ROUNDTRIP_FAILED" => "导出后读回的内容与原内容不一致，已停止，原文件没有改动。", "What was read back after export differs from the original. Stopped; the original files are unchanged.",
    TaskExportLocked = "TASK_EXPORT_LOCKED" => "任务文件正在被 Excel 打开，暂时无法导出；关闭 Excel 后点「立即导出」。", "The task file is open in Excel, so it cannot be exported now. Close Excel, then click Export now.",
    TaskExportFailed = "TASK_EXPORT_FAILED" => "导出到任务文件夹失败，原文件没有改动；任务已保存在鸿雁中。", "Export to the task folder failed; the original files are unchanged and the tasks are saved in Hongyan.",
    TaskExportInUse = "TASK_EXPORT_IN_USE" => "任务文件被其他程序占用（例如资源管理器的预览窗格、WPS 或同步软件），暂时无法替换；任务已保存在鸿雁中，关闭占用的程序后点「立即导出」。", "Another program is using the task file (such as the File Explorer preview pane, WPS or sync software), so it cannot be replaced now. The tasks are saved in Hongyan; close that program, then click Export now.",
    TaskExportDenied = "TASK_EXPORT_DENIED" => "鸿雁没有权限写入任务文件夹（可能被安全软件拦截）；任务已保存在鸿雁中，原文件没有改动。", "Hongyan has no permission to write to the task folder (possibly blocked by security software). The tasks are saved in Hongyan and the original files are unchanged.",
    TaskStoreLocked = "TASK_STORE_LOCKED" => "无法打开本机任务库（需要当初创建它的 Windows 用户）。可从任务文件夹的 任务数据.json 恢复。", "The local task store cannot be opened (it needs the Windows user who created it). It can be restored from 任务数据.json in the task folder.",
}

/// 连不上服务器（原 NETWORK_CODES）：离线发件箱排队、断网重试、显示缓存都以它为准。
pub const NETWORK: [ErrorCode; 2] = [ErrorCode::NetworkError, ErrorCode::TlsError];

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ErrorCode {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

/// 代码字符串 → 文字；未知或非字符串得到通用说明（原 `user_message`）。
pub fn user_message(code: &str) -> &'static str {
    ErrorCode::parse(code).map_or(GENERIC, ErrorCode::text)
}

/// 应用错误：只携带固定代码和可选的操作标识、诊断类别，从不携带远端数据。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppError {
    pub code: ErrorCode,
    pub operation_id: String,
    pub category: String,
}

impl AppError {
    pub fn new(code: ErrorCode) -> Self {
        Self { code, operation_id: String::new(), category: String::new() }
    }

    pub fn with_category(code: ErrorCode, category: impl Into<String>) -> Self {
        Self { code, operation_id: String::new(), category: category.into() }
    }
}

impl From<ErrorCode> for AppError {
    fn from(code: ErrorCode) -> Self {
        Self::new(code)
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code.as_str())
    }
}

impl std::error::Error for AppError {}

pub type AppResult<T> = Result<T, AppError>;

/// （代码字段, 文字字段）：后端只返回代码，边界处按代码补上页面显示的文字。顺序有意义。
pub const TEXT_FIELDS: &[(&str, &str)] = &[
    ("failureCode", "failureMessage"),
    ("serverErrorCode", "serverError"),
    ("unavailableCode", "unavailable"),
    ("errorCode", "error"),
    ("code", "message"),
    ("error", "message"),
];

fn looks_like_code(s: &str) -> bool {
    let b = s.as_bytes();
    (3..=64).contains(&b.len())
        && b[0].is_ascii_uppercase()
        && b.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
}

/// 就地为结果中的每个固定代码补上文字（嵌套对象和数组也补，最深 6 层）。
/// 已有文字的字段、不像代码的值都不动（原 `with_text`）。
pub fn with_text(value: &mut serde_json::Value) {
    fill(value, 0);
}

fn fill(value: &mut serde_json::Value, depth: usize) {
    use serde_json::Value;
    if depth > 6 {
        return;
    }
    match value {
        Value::Array(items) => items.iter_mut().for_each(|v| fill(v, depth + 1)),
        Value::Object(map) => {
            for (code_key, text_key) in TEXT_FIELDS {
                let code = match map.get(*code_key) {
                    Some(Value::String(c)) if looks_like_code(c) => c.clone(),
                    _ => continue,
                };
                let has_text = map.get(*text_key).is_some_and(truthy);
                if !has_text {
                    map.insert((*text_key).to_owned(), Value::String(user_message(&code).to_owned()));
                }
            }
            for v in map.values_mut() {
                if v.is_object() || v.is_array() {
                    fill(v, depth + 1);
                }
            }
        }
        _ => {}
    }
}

fn truthy(v: &serde_json::Value) -> bool {
    use serde_json::Value;
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// 登录失败的说明（当前语言）；其余按代码表。
pub fn login_message(code: &str, category: &str) -> String {
    login_message_in(code, category, crate::i18n::current())
}

/// 指定语言的登录失败说明：用直白的语言告诉用户发生了什么和可以怎么做，不暴露内部异常名。
pub fn login_message_in(code: &str, category: &str, lang: crate::i18n::Lang) -> String {
    use crate::i18n::Lang;
    if code == "INTERNAL_ERROR" {
        let stage = category.split(':').next().unwrap_or_default();
        return match (lang, stage) {
            (Lang::Zh, "initialize") => "无法准备本机登录数据，请关闭后重新打开鸿雁再试。",
            (Lang::Zh, "login") => "登录连接遇到意外错误，请检查网络后重试。",
            (Lang::Zh, "operation") => "登录过程遇到意外错误，请稍后重试。",
            (Lang::Zh, _) => "登录未完成，请稍后重试。",
            (Lang::En, "initialize") => "Could not prepare local sign-in data. Restart Hongyan and try again.",
            (Lang::En, "login") => {
                "An unexpected error happened while connecting to sign in. Check the network and try again."
            }
            (Lang::En, "operation") => "An unexpected error happened while signing in. Try again later.",
            (Lang::En, _) => "Sign-in did not finish. Try again later.",
        }
        .to_owned();
    }
    match ErrorCode::parse(code) {
        Some(c) => c.text_in(lang).to_owned(),
        None => match lang {
            Lang::Zh => "登录未完成，服务器返回了未能识别的错误，请稍后重试。",
            Lang::En => "Sign-in did not finish because the server returned an unrecognized error. Try again later.",
        }
        .to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_code_round_trips_and_has_text() {
        for c in ErrorCode::ALL {
            assert_eq!(ErrorCode::parse(c.as_str()), Some(*c));
            assert!(!c.text().is_empty());
            assert!(looks_like_code(c.as_str()), "{c}");
        }
        assert_eq!(ErrorCode::ALL.len(), 198);
    }

    #[test]
    fn unknown_code_gets_generic_text() {
        assert_eq!(user_message("NOT_A_CODE_X"), GENERIC);
        assert_eq!(user_message("NETWORK_ERROR"), "网络连接失败，请检查网络后重试。");
    }

    /// 每个代码都有中英两句；英文里不出现中文（任务文件夹里的中文文件名除外）。
    #[test]
    fn every_code_speaks_both_languages() {
        use crate::i18n::Lang;
        let cjk = |t: &str| t.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        for code in ErrorCode::ALL {
            let (zh, en) = (code.text_in(Lang::Zh), code.text_in(Lang::En));
            assert!(cjk(zh) && !en.is_empty() && en != zh, "{}", code.as_str());
            let file_names = matches!(code, ErrorCode::TaskFolderInvalid | ErrorCode::TaskStoreLocked);
            assert!(file_names || !cjk(en), "{}", code.as_str());
        }
        // 不在测试里切换全局语言（并行的测试会读到）；text() 就是 text_in(current())。
        assert_eq!(
            ErrorCode::NetworkError.text_in(Lang::En),
            "Network connection failed. Check the network and try again."
        );
    }

    #[test]
    fn with_text_fills_codes_only() {
        let mut v = json!({"errorCode":"NETWORK_ERROR","items":[{"failureCode":"SEND_REJECTED"}],
                           "code":"lowercase","message":"", "error":"AUTH_REJECTED"});
        with_text(&mut v);
        assert_eq!(v["error"], "AUTH_REJECTED"); // errorCode does not overwrite an existing error field
        assert_eq!(v["items"][0]["failureMessage"], "服务器明确拒绝了这封邮件。");
        assert_eq!(v["message"], ErrorCode::AuthRejected.text()); // ('error','message') fills the empty message
        let mut w = json!({"errorCode":"NETWORK_ERROR"});
        with_text(&mut w);
        assert_eq!(w["error"], "网络连接失败，请检查网络后重试。");
    }

    #[test]
    fn login_message_diagnostics() {
        use crate::i18n::Lang;
        assert_eq!(
            login_message_in("INTERNAL_ERROR", "login:OSError", Lang::Zh),
            "登录连接遇到意外错误，请检查网络后重试。"
        );
        assert_eq!(
            login_message_in("INTERNAL_ERROR", "login:OSError", Lang::En),
            "An unexpected error happened while connecting to sign in. Check the network and try again."
        );
        assert_eq!(login_message_in("INTERNAL_ERROR", "x:y", Lang::Zh), "登录未完成，请稍后重试。");
        assert_eq!(login_message_in("INTERNAL_ERROR", "x:y", Lang::En), "Sign-in did not finish. Try again later.");
        assert_eq!(login_message_in("WHATEVER", "", Lang::Zh), "登录未完成，服务器返回了未能识别的错误，请稍后重试。");
        assert_eq!(
            login_message_in("WHATEVER", "", Lang::En),
            "Sign-in did not finish because the server returned an unrecognized error. Try again later."
        );
        assert_eq!(login_message_in("AUTH_REJECTED", "", Lang::En), "The server rejected the account or password.");
    }
}
