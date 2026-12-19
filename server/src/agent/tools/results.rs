//! The names of tool result variants, and the re-wrap of a request-side
//! result into its history-side form.

use warp_multi_agent_api::message::tool_call_result::Result as HistoryResult;
use warp_multi_agent_api::request::input::tool_call_result::Result as InputResult;

/// The request and history wrappers of a tool result share payload types but
/// not field numbers. This pairs each request-side variant with its history
/// variant and its name, and generates the re-wrap and the two name lookups.
macro_rules! result_variants {
    ($($input:ident => $history:ident, $name:literal;)*) => {
        /// The history-side form of a request-side tool result.
        #[allow(deprecated)]
        pub fn rewrap_result(result: &InputResult) -> HistoryResult {
            match result {
                $(InputResult::$input(payload) => HistoryResult::$history(payload.clone()),)*
            }
        }

        /// The protocol field name of a request-side tool result.
        #[allow(deprecated)]
        pub fn input_result_name(result: &InputResult) -> &'static str {
            match result {
                $(InputResult::$input(_) => $name,)*
            }
        }

        /// The name of a history-side tool result's tool.
        #[allow(deprecated)]
        pub fn result_name(result: &HistoryResult) -> &'static str {
            match result {
                $(HistoryResult::$history(_) => $name,)*
                HistoryResult::Server(_) => "server",
                HistoryResult::Cancel(_) => "cancel",
                HistoryResult::Subagent(_) => "subagent",
            }
        }
    };
}

result_variants! {
    RunShellCommand => RunShellCommand, "run_shell_command";
    ReadFiles => ReadFiles, "read_files";
    SearchCodebase => SearchCodebase, "search_codebase";
    ApplyFileDiffs => ApplyFileDiffs, "apply_file_diffs";
    SuggestPlan => SuggestPlan, "suggest_plan";
    SuggestCreatePlan => SuggestCreatePlan, "suggest_create_plan";
    Grep => Grep, "grep";
    FileGlob => FileGlob, "file_glob";
    ReadMcpResource => ReadMcpResource, "read_mcp_resource";
    CallMcpTool => CallMcpTool, "call_mcp_tool";
    WriteToLongRunningShellCommand => WriteToLongRunningShellCommand,
        "write_to_long_running_shell_command";
    SuggestNewConversation => SuggestNewConversation, "suggest_new_conversation";
    FileGlobV2 => FileGlobV2, "file_glob_v2";
    SuggestPrompt => SuggestPrompt, "suggest_prompt";
    OpenCodeReview => OpenCodeReview, "open_code_review";
    InitProject => InitProject, "init_project";
    ReadDocuments => ReadDocuments, "read_documents";
    EditDocuments => EditDocuments, "edit_documents";
    CreateDocuments => CreateDocuments, "create_documents";
    ReadShellCommandOutput => ReadShellCommandOutput, "read_shell_command_output";
    UseComputer => UseComputer, "use_computer";
    InsertReviewComments => InsertReviewComments, "insert_review_comments";
    RequestComputerUse => RequestComputerUseResult, "request_computer_use";
    ReadSkill => ReadSkill, "read_skill";
    FetchConversation => FetchConversation, "fetch_conversation";
    SendMessageToAgent => SendMessageToAgent, "send_message_to_agent";
    TransferShellCommandControlToUser => TransferShellCommandControlToUser,
        "transfer_shell_command_control_to_user";
    AskUserQuestion => AskUserQuestion, "ask_user_question";
    UploadFileArtifact => UploadFileArtifact, "upload_file_artifact";
    RunAgentsResult => RunAgentsResult, "run_agents_result";
    WaitForEvents => WaitForEvents, "wait_for_events";
    StartRecording => StartRecording, "start_recording";
    StopRecording => StopRecording, "stop_recording";
    DeniedByHook => DeniedByHook, "denied_by_hook";
}
