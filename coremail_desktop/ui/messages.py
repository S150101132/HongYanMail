"""Fixed, non-echoing user messages for error codes.

Only the code selects text from this table. Exception text, server responses,
URLs, addresses and message content never reach the interface, so a failure can
never display a value the user did not just type.
"""
import re


MESSAGES = {
    'LOCAL_STORAGE_UNAVAILABLE': '无法访问本机草稿或发送记录。请关闭程序，从文件资源管理器重新启动鸿雁；本机保存和发送需要该目录的访问权限。',
    'UNSUPPORTED_LOGIN': '服务器未返回受支持的登录表单，请确认服务器地址，或稍后重试。',
    'ATTACHMENT_UNAVAILABLE': '无法读取所选附件，请检查文件和权限。',
    'INVALID_ATTACHMENT': '附件名称或类型无效，未上传。',
    'ATTACHMENT_TOO_LARGE': '最多 20 个附件，单个不超过 10 MiB，总计不超过 20 MiB。',
    'ATTACHMENT_UPLOAD_FAILED': '附件上传未完整确认，邮件未提交。请检查后重试。',
    'INVALID_SEARCH': '请输入 1 至 1000 个字符的搜索内容，或至少选择一个有效的筛选条件。',
    'INVALID_CONTACT': '通讯录参数无效，请重新选择部门。',
    'INVALID_MAIL_ACTION': '邮件操作参数无效，未提交修改。',
    'MAIL_UPDATE_UNCONFIRMED': '邮件状态更新结果未确认，请刷新核对后再操作。',
    'REPLY_SOURCE_REQUIRED': '这份回复缺少原邮件来源，请从原邮件重新发起回复。',
    'REPLY_SOURCE_MISMATCH': '原邮件与草稿引用不一致，请从原邮件重新发起回复。',
    'NETWORK_ERROR': '网络连接失败，请检查网络后重试。',
    'TLS_ERROR': '服务器 TLS 证书验证失败，已停止连接。',
    'AUTH_REJECTED': '账号或密码被服务器拒绝。',
    'AUTH_CHALLENGE': '服务器要求额外身份验证，当前预览版暂不支持。',
    'NOT_AUTHENTICATED': '尚未登录，请先登录再执行此操作。',
    'SESSION_EXPIRED': '会话已失效，请重新登录。',
    'RESPONSE_INCOMPATIBLE': '服务器返回的结构与当前预览版不兼容，已停止处理。',
    'PARSE_FAILED': '邮件正文无法解析，已保留摘要。',
    'MESSAGE_TOO_LARGE': '邮件超过当前大小限制，已保留摘要并停止解析。',
    'DRAFT_SAVE_FAILED': '本机草稿保存失败：内容仍保留在窗口中，请勿关闭。',
    'STALE_REVISION': '草稿版本已变化，请保留当前内容并重新保存。',
    'SEND_REJECTED': '服务器明确拒绝了这封邮件。',
    'SEND_OUTCOME_UNKNOWN': '发送结果待确认：请先核对已发送，本应用不会自动重发。',
    'CERT_LOCKED': '此邮件需要证书：请先解锁本机证书。',
    'CERT_UNLOCK_FAILED': '证书密码不正确或文件已损坏。',
    'CERT_FILE_UNAVAILABLE': '无法读取所选证书文件。',
    'CERT_FORMAT_UNSUPPORTED': '证书格式不受支持，未做任何猜测处理。',
    'CERT_KEY_MISMATCH': '证书与私钥不匹配。',
    'CERT_PRIVATE_KEY_MISSING': '证书文件不包含私钥。',
    'CERT_ALGORITHM_UNSUPPORTED': '证书算法不在当前支持的范围内。',
    'DECRYPT_FAILED': '解密失败：私钥与该加密邮件不匹配或内容已损坏。',
    'UNSUPPORTED_ENCRYPTION_FORMAT': '该加密格式尚未验证支持，未按明文处理。',
    'ENCRYPTED_ALGORITHM_UNSUPPORTED': '这封邮件使用当前版本还不支持的加密算法（实测为 3DES），已如实报告，不会显示为空正文。',
    'RECIPIENT_CERT_MISSING': '缺少收件人证书，已阻止加密发送，不会降级为明文。',
    'RECIPIENT_CERT_EXPIRED': '收件人证书已过期，已阻止加密发送。',
    'RECIPIENT_CERT_USAGE': '收件人证书用途不允许加密，已阻止发送。',
    'RECIPIENT_CERT_UNTRUSTED': '收件人证书尚未由你明确信任，已阻止发送。',
    'ENCRYPTION_REQUIRED': '需要可用的收件人证书及已验证的加密提交接口，已阻止发送。',
    'ENCRYPTED_SUBMISSION_UNVERIFIED': '加密邮件不能走明文发送通道，已阻止发送。',
    'WRITE_DENIED': '没有写入该位置的权限（可能被本机安全策略阻止），请换一个文件夹，例如鸿雁数据目录旁的文件夹或 D 盘。',
    'OWN_CERT_MISSING': '公司通讯录中没有你自己的加密证书，已发送的加密邮件将无法再打开，已阻止发送。',
    'ENCRYPT_FAILED': '无法生成加密载荷，已阻止发送。',
    'ENCRYPTED_TOO_LARGE': '加密或签名后邮件超过 25 MB（附件编码后约增大三分之一），未发送。请把附件拆到几封邮件里，或关闭“加密发送”和“签名”后再发。',
    'SIGN_FAILED': '无法生成数字签名，已阻止发送，不会改为不签名发送。',
    'CERT_SIGN_USAGE': '个人证书的用途不允许数字签名，请关闭“签名”后发送。',
    'INVALID_SIGNED_MESSAGE': '邮件签名结构无法识别，无法验证签名。',
    'SIGN_CERT_ADDRESS_MISMATCH': '个人证书上的邮箱与发件地址不一致，请关闭“签名”或改用证书上的地址发送。',
    'CERT_FILE_TOO_LARGE': '证书文件超过大小限制，已停止处理。',
    'INVALID_ENCRYPTED_MESSAGE': '加密邮件内容不完整或已损坏，无法解密。',
    'NESTED_CRYPTO_UNSUPPORTED': '该邮件包含嵌套加密，当前预览版不支持。',
    'INVALID_RECIPIENT': '请填写有效的完整邮箱地址。',
    'RECIPIENT_REQUIRED': '请填写至少一个有效收件人。',
    'INVALID_SUBJECT': '主题不能包含换行。',
    'INVALID_ENCRYPTED_PAYLOAD': '加密载荷为空或格式无效，已阻止发送。',
    'REPLY_CONTRACT_UNVERIFIED': '回复引用头协议尚未完成真实验证，已阻止提交。',
    'INVALID_RESPONSE': '服务器响应结构无法识别，已停止处理。',
    'RESPONSE_TOO_LARGE': '服务器响应超过大小限制，已停止处理。',
    'RPC_REJECTED': '服务器拒绝了该请求。',
    'RPC_NOT_ALLOWED': '当前预览版不允许调用该服务器接口。',
    'MESSAGE_UNAVAILABLE': '这封邮件的内容在服务器上不可用。',
    'INVALID_PAGE': '分页参数无效，已停止加载。',
    'UNSAFE_ORIGIN': '检测到跨来源跳转，已停止以保护凭据。',
    'INVALID_LOCAL_ID': '本机草稿标识无效。',
    'PROTECTION_FAILED': '本机加密保护失败，未保存明文。',
    'UNPROTECT_FAILED': '本机加密记录无法解开，已保留原记录。',
    'DPAPI_UNAVAILABLE': '当前 Windows 用户级保护不可用。',
    'SESSION_CLOSED': '会话已关闭。',
    'OPERATION_NOT_ALLOWED': '当前预览版不支持该操作。',
    'INVALID_REQUEST': '请求无效。',
    'DEMO_WRITE_DISABLED': '演示模式不保存或发送邮件。',
    'INVALID_SCHEDULE': '定时发送时间需在 1 分钟之后、一年以内，请重新选择。',
    'SCHEDULE_ENCRYPTED_UNSUPPORTED': '服务器不接受加密邮件的定时发送。可以立即加密发送，或取消定时；鸿雁不会改成明文发送。',
    'SCHEDULE_ZONE_UNSUPPORTED': '无法确定邮箱账号设置的时区，为避免发错时间，已停止定时发送。',
    'SCHEDULE_UNCONFIRMED': '服务器没有确认已取消定时发送，请刷新草稿箱核对。',
    'NOT_SCHEDULED': '这封邮件不是定时邮件，或已经发出。',
    'RECALL_UNSUPPORTED': '本邮箱未开放撤回功能（服务器策略），这封邮件无法撤回。',
    'RECALL_EXPIRED': '邮件已超过可撤回的期限。',
    'RECALL_NOT_FOUND': '服务器上找不到这封邮件，无法撤回。',
    'RECALL_UNCONFIRMED': '服务器没有返回撤回结果，请稍后在投递状态中核对，不要当作已撤回。',
    'SIGNATURE_TOO_LARGE': '签名最多放 5 张图片，图片合计不超过 1 MB，文字不超过 2 万字。请缩小或删减后再保存。',
    'INVALID_SIGNATURE': '签名中有无法识别的图片，请删除后重新插入。',
    'INVALID_GROUP': '收件人组需要 1 至 40 个字符的名称和 1 至 200 个有效邮箱地址。',
    'GROUP_LIMIT': '最多保存 100 个收件人组，请先删除不用的组。',
    'GROUP_EXISTS': '已有同名的收件人组，请换一个名称。',
    'GROUP_NOT_FOUND': '这个收件人组已被删除。',
    'PRINT_FAILED': '打印或导出 PDF 未完成，请重试或换一个保存位置。',
    'RECALL_LATER': '撤回需要等待更长时间，请稍后再试。',
    'DELIVERY_STATUS_EXPIRED': '投递记录只保留一段时间，这封邮件的记录已过期。',
    'SHARED_READ_ONLY': '你对这个共享邮箱只有查看权限，不能更改邮件的状态或位置。',
    'SHARED_SEND_DENIED': '你没有以这个共享邮箱身份发信的权限，请改用自己的地址发送。',
    'SHARED_MOVE_OUTSIDE': '共享邮箱的邮件只能在该邮箱的文件夹之间移动。',
    'INVALID_RULE': '规则内容不完整或无效：请填写名称、至少一个条件和一个动作。',
    'RULE_NOT_EDITABLE': '这条规则包含鸿雁暂不支持的条件或动作，请在网页版中修改；在这里可以启用、停用、排序或删除。',
    'RULE_NAME_EXISTS': '已有同名的收信规则，请换一个名称。',
    'RULE_UNCONFIRMED': '服务器没有确认规则的修改，请刷新规则列表核对。',
    'RULE_MATCH_UNVERIFIED': '服务器返回的匹配邮件与收件箱全部邮件一样多，无法确认是按这条规则筛选的，已停止执行。请在网页版核对规则。',
    'RULE_NOT_APPLICABLE':'只有「移动到」「标为已读」「添加星标」动作的规则可以对已有邮件执行；转发不会对已有邮件执行。',
    'INVALID_AUTOREPLY': '自动回复设置无效：开启时需要填写回复内容和开始时间，结束时间不能早于开始时间。',
    'AUTOREPLY_ENDED': '结束时间已经过去，请调整时间后再开启自动回复。',
    'AUTOREPLY_UNCONFIRMED': '服务器没有确认自动回复的修改，请重新打开设置核对。',
    'INVALID_TAG': '标签名称无效：最多 12 个汉字或 24 个字母，不能包含引号、斜杠和 % : * ? < > | = , ^ 等符号。',
    'TAG_EXISTS': '已有同名标签，请换一个名称。',
    'TAG_LIMIT': '标签数量已达上限（100 个），请先删除不用的标签。',
    'TAG_UNCONFIRMED': '服务器没有确认标签的修改，请刷新后核对。',
    'INVITE_UNAVAILABLE': '服务器上找不到这封邀请对应的日程，无法在这里答复，请在网页版日历中处理。',
    'SHARED_UNAVAILABLE': '无法打开这个共享邮箱，可能已不再与你共享。',
    'DRAFT_ENCRYPTED_LOCAL': '加密或签名邮件的草稿只保存在本机（已加密），不会以明文存到服务器草稿箱。',
    'DRAFT_SAVE_UNCONFIRMED': '服务器没有确认草稿已保存，请稍后在草稿箱核对。本机草稿已保留。',
    'DRAFT_SCHEDULED': '这是一封定时邮件，请先取消定时，再继续编辑。',
    'DRAFT_UNAVAILABLE': '无法在这里编辑这份草稿：它属于共享邮箱，或已不在服务器草稿箱中。',
    'SEND_NOT_HELD': '这封邮件已经开始发送，无法撤销。',
    'EML_INVALID': '这个文件不是有效的邮件（.eml），无法打开。',
    'EML_TOO_LARGE': '邮件文件超过 40 MiB，无法打开。',
    'COPY_FAILED': '无法复制邮件：本机不允许写入临时文件夹。',
    'EML_UNREADABLE': '无法读取这个邮件文件：它可能已被移动、删除，或正被其他程序占用。',
    'INVALID_FOLDER': '找不到这个文件夹，请刷新后重试。',
    'INVALID_FOLDER_NAME': '文件夹名称不能为空，最长 12 个汉字或 24 个字母，且不能包含 % \' " \\ / : * ? < > | = , ^ 等字符。',
    'FOLDER_EXISTS': '同一位置已有同名文件夹，请换一个名称。',
    'FOLDER_DEPTH_LIMIT': '文件夹最多只能嵌套 5 层。',
    'FOLDER_HAS_CHILDREN': '这个文件夹下还有子文件夹，请先删除或移走子文件夹。',
    'FOLDER_NOT_EMPTY': '文件夹里还有邮件，未删除。请刷新后重试。',
    'SYSTEM_FOLDER': '系统文件夹不能重命名或删除。',
    'PURGE_NOT_ALLOWED': '只有「已删除」和「垃圾邮件」里的邮件可以彻底删除。',
    'SPAM_NOT_ALLOWED': '这里的邮件不能举报为垃圾邮件。',
    'INVALID_SENDER': '请输入有效的邮箱地址，或 *@域名 表示整个域名。',
    'SENDER_IS_SELF': '不能把自己的邮箱地址或本单位域名加入黑名单。',
    'SENDER_LIST_LIMIT': '名单最多 500 项，请先删除不用的条目。',
    'PREVIEW_UNAVAILABLE': '这个附件不能在鸿雁里预览，请用系统中的程序打开。',
    'ATTACHMENT_BLOCKED': '这是程序或脚本文件，为安全起见不能从邮件直接打开。如确实需要，请先保存，确认来源可靠后再运行。',
    'AI_NOT_CONFIGURED': '还没有设置 AI 助手，请在「设置 → AI 助手」中填写 API Key。',
    'INVALID_AI_SETTINGS': 'AI 设置无效：接口地址须以 https:// 开头；模型名称和 API Key 不能包含空格或中文。',
    'AI_NOT_FOUND': 'AI 接口地址或模型名称不正确，服务器上没有找到对应的接口。',
    'AI_AUTH_FAILED': 'API Key 无效或已停用，请在「设置 → AI 助手」中重新填写。',
    'AI_QUOTA': 'AI 服务账户余额不足，请充值后再试。',
    'AI_RATE_LIMITED': 'AI 服务请求过于频繁，请稍后再试。',
    'AI_TIMEOUT': 'AI 服务响应超时，请稍后再试。',
    'AI_UNAVAILABLE': 'AI 服务暂时不可用，请稍后再试。',
    'AI_CONTEXT_TOO_LONG': '邮件太长，超出了 AI 模型一次能处理的长度。',
    'AI_BAD_RESPONSE': 'AI 服务没有返回可用的结果，请重试。',
    'AI_ENCRYPTED_CONFIRM': '这是一封加密邮件，需要你确认后才会发送给 AI 服务。',
    'AI_MAIL_UNAVAILABLE': '这封邮件的正文还没有下载到本机，请先打开邮件再总结。',
    'INVALID_QUESTION': '请输入要问的问题（不超过 500 字）。',
    'AI_CANCELLED': '已取消。',
    'AI_INVALID_INPUT': '没有可以交给 AI 处理的文字，或者请求无效。',
    'MCP_OFF': '没有在「设置 → AI 助手」里打开「允许本机 AI 工具读取邮箱」。',
    'AI_TEXT_TOO_LONG': '文字太长（最多 8000 字），请分段处理。',
    'AI_NOT_A_THREAD': '这封邮件不属于多封邮件的会话。',
    'AI_PLAN_EXPIRED': '这个计划已过期或已被新的计划取代，请在对话里重新说一遍。',
    'AI_PLAN_TOO_LARGE': '一次最多操作 200 封邮件，请缩小范围后再说一遍。',
    'MEMORY_UNAVAILABLE': '无法打开本机的理解与记忆数据，邮件功能不受影响。',
    'MEMORY_KEY_MISSING': '本机的理解与记忆数据无法解密（密钥丢失或不匹配）。原文件已保留，没有新建空记录；邮件功能不受影响。',
    'MEMORY_INVALID': '无效：项目名不超过 30 字，最多 60 个项目；修改后的事实不超过 80 字。',
    'MEMORY_NOT_FOUND': '没有找到这个项目或这条记忆，可能已被合并或清除。',
    'PROFILE_INVALID': '无效：每条不超过 120 字；邮箱只能写在「人」这一组。',
    'PROFILE_FULL': '「关于我」最多 80 条，请先删掉一些不再需要的。',
    'NOTE_INVALID': '无效：标题不超过 40 字，文件夹 20 字，说明 60 字；域名、邮箱要写完整，关键词至少 3 个字，每类最多 20 个。也可能这份资料或这处改动已经不在了。',
    'NOTE_FULL': '放不下：一份资料正文最多 4000 字，资料最多 60 份（已归档的不算）。',
    'NOTE_EXPORT': '无法导出：这个位置不能写入，请换一个文件夹。',
    'NOTE_IMPORT':'无法导入：请选择不超过 64 KB 的 .md 或 .txt 文本文件，第一行是标题。',
    'PROFILE_REFERENCE': '无法读取这个参考资料：请选择不超过 400 KB 的 .md 或 .txt 文本文件。',
    'TASK_RELATION_CYCLE': '任务关系不能成环：上级任务或前置任务最终又指回了这条任务。',
    'UNDERSTAND_INVALID':'设置无效：请检查文件夹、发件人（邮箱地址或 @域名）和关键字（不超过 20 字）。',
    'UNDERSTAND_NOT_FOUND': '这封邮件还没有理解结果。',
    'UNDERSTAND_RULE_LIMIT': '规则已达上限（300 条），请先在「设置 → AI 助手」中删除不用的规则。',
    'ARCHIVE_NOT_FOUND': '找不到本地存档：请在「设置 → 本地存档」中选择官方客户端的邮箱文件夹（其中应有 archmails 文件夹）。',
    'ARCHIVE_UNSUPPORTED': '本地存档的格式无法识别，已跳过。',
    'ARCHIVE_CHANGED': '本地存档已被官方客户端修改，请在「设置 → 本地存档」中重新扫描。',
    'ARCHIVE_SCANNING': '正在扫描本地存档，请稍候。',
    'ARCHIVE_PST_NOT_FOUND': '找不到 Outlook 数据文件：请在「设置 → 本地存档」中选择一个 .pst 文件。',
    'TASK_NOT_FOUND': '找不到这条任务，请刷新任务列表。',
    'INVALID_TASK_COMMAND': '请用一句话说明要对任务做什么（不超过 1000 字）。',
    'TASK_MAIL_LIMIT': '一次最多选择 5 封邮件转为任务。',
    'WEEKLY_INVALID': '周报内容格式有误，请重新打开周报后再试。',
    'WEEKLY_WEEK_CHANGED': '已进入新的一周，请重新打开周报。',
    'TASK_UNDO_UNAVAILABLE': '这一步不能撤销：可能已经撤销过，或者它改的内容之后都已被改动；新建的任务不能撤销，可以取消任务。',
    'TASK_INVALID': '任务内容无效：请检查必填项，日期须为真实日期（年-月-日）。',
    'TASK_STATUS_INVALID': '不能这样改状态：完成和取消请用「标记完成」「取消任务」，已归档的任务请用「重新打开」。',
    'TASK_BLOCKER_REQUIRED': '改为「受阻」时请填写阻塞与依赖。',
    'TASK_REASON_REQUIRED': '请填写原因。',
    'TASK_PLAN_REF': '这项操作依赖计划里的新任务，新任务没有建立，所以没有执行。',
    'TASK_CONFLICT': '这条任务刚刚被修改过，请重新打开后再改。',
    'TASK_VERIFY_FAILED': '保存后的核验没有通过，请重新打开任务中心查看；详情已记入错误日志。',
    'TASK_NOT_IMPORTED': '还没有导入任务：请先在「设置 → 任务中心」中从任务文件夹导入。',
    'TASK_FOLDER_INVALID': '任务文件夹里找不到 未完成任务.xlsx 和 已完成任务.xlsx（恢复时还需要 任务数据.json）。',
    'TASK_FOLDER_LIVE': '正式使用期间不能更换任务文件夹；请先「停用正式模式」。',
    'TASK_IMPORT_LAYOUT': '工作簿的工作表名称或第 4 行表头与任务表不一致，未导入。',
    'TASK_IMPORT_DUPLICATE': '工作簿里有重复的任务编号，未导入。',
    'TASK_IMPORT_INVALID': '工作簿无法完整读取，或有状态与所在工作表不符的任务，未导入。',
    'TASK_ROUNDTRIP_FAILED': '导出后读回的内容与原内容不一致，已停止，原文件没有改动。',
    'TASK_EXPORT_LOCKED': '任务文件正在被 Excel 打开，暂时无法导出；关闭 Excel 后点「立即导出」。',
    'TASK_EXPORT_FAILED': '导出到任务文件夹失败，原文件没有改动；任务已保存在鸿雁中。',
    'TASK_EXPORT_IN_USE': '任务文件被其他程序占用（例如资源管理器的预览窗格、WPS 或同步软件），暂时无法替换；任务已保存在鸿雁中，关闭占用的程序后点「立即导出」。',
    'TASK_EXPORT_DENIED': '鸿雁没有权限写入任务文件夹（可能被安全软件拦截）；任务已保存在鸿雁中，原文件没有改动。',
    'TASK_STORE_LOCKED': '无法打开本机任务库（需要当初创建它的 Windows 用户）。可从任务文件夹的 任务数据.json 恢复。',
}

GENERIC = '操作未完成。请检查连接或稍后重试，本应用不会自动重发邮件。'


def user_message(code) -> str:
    if isinstance(code, str):
        return MESSAGES.get(code, GENERIC)
    return GENERIC


CODE_RE = re.compile(r'[A-Z][A-Z0-9_]{2,63}')
# (code field, text field): the backend returns only fixed codes (K4); the edge (shell.py, the
# MCP server) fills the text the page shows. Order matters: errorCode fills error first.
TEXT_FIELDS = (('failureCode', 'failureMessage'), ('serverErrorCode', 'serverError'), ('unavailableCode', 'unavailable'),
               ('errorCode', 'error'), ('code', 'message'), ('error', 'message'))


def with_text(value, depth=0):
    """value with the text for each fixed code filled in, in place (dicts and lists inside it
    too). A field already holding text is left alone; so is anything that is not a code."""
    if depth > 6:
        return value
    if isinstance(value, list):
        for item in value:
            with_text(item, depth + 1)
    elif isinstance(value, dict):
        for code_key, text_key in TEXT_FIELDS:
            code = value.get(code_key)
            if isinstance(code, str) and CODE_RE.fullmatch(code) and not value.get(text_key):
                value[text_key] = user_message(code)
        for item in value.values():
            if isinstance(item, (dict, list)):
                with_text(item, depth + 1)
    return value


def login_message(code, category='') -> str:
    if code == 'INTERNAL_ERROR':
        stages = {'initialize':'本机初始化', 'login':'登录连接', 'operation':'登录处理'}
        parts = category.split(':') if isinstance(category,str) else []
        kinds = {'PermissionError','OSError','TypeError','ValueError','AttributeError','ImportError','RuntimeError','Exception'}
        if len(parts)==2 and parts[0] in stages and parts[1] in kinds:
            return f'{stages[parts[0]]}失败，请重试。诊断码：{parts[0]}/{parts[1]}（不含密码）。'
        return '登录未完成，请重试。诊断码：INTERNAL_ERROR。'
    if code in MESSAGES: return MESSAGES[code]
    return '登录未完成，服务器返回了尚未识别的错误。请稍后重试。'
