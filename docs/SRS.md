# Software Requirements Specification — AI Task Manager

**Phiên bản:** 0.3 · **Trạng thái:** Baseline để triển khai theo từng milestone
**Phạm vi:** Local single-user Agent Orchestrator tích hợp Pi Agent
**Nguồn yêu cầu:** Thiết kế đã thống nhất và UI POC; những mặc định chưa được chốt được đánh dấu [Đề xuất].

## 1. Mục tiêu và phạm vi

AI Task Manager quản lý công việc AI thực thi trên máy tính cá nhân. Một Project có thể chứa nhiều Git repository; một Task sử dụng một hoặc nhiều repository và thực thi bằng một Agent hoặc một Workflow. AI đề xuất Goal trước khi thực thi; chỉ phiên bản Goal được người dùng phê duyệt mới là hợp đồng triển khai. Task chỉ hoàn thành khi toàn bộ bước bắt buộc và tiêu chí nghiệm thu đều được kiểm chứng.

### 1.1. Mục tiêu

- Quản lý Project, repository, Task, Agent/Model, Workflow và phiên chat tại một nơi.
- Tổ chức hàng đợi, thực thi đồng thời có giới hạn, dừng, retry và phục hồi an toàn.
- Cung cấp khả năng theo dõi thực thi, kết quả kiểm tra và bằng chứng truy vết đến Goal.
- Giữ dữ liệu và quyền điều phối trên máy local; giảm thao tác thủ công, tránh triển khai ngoài phạm vi đã duyệt.
- Giao diện tối giản: Tasks (mặc định), Projects, Chat, Settings.

### 1.2. Trong phạm vi MVP

Project nhiều repository; cấu hình Agent/Workflow; tạo Task; đề xuất, chỉnh sửa, duyệt và quản lý phiên bản Goal; lập kế hoạch execution; điều phối qua Pi; workspace isolation; kiểm chứng, retry có giới hạn; approval gate; logs, evidence; settings; chat; lưu trữ cục bộ.

### 1.3. Ngoài phạm vi MVP

Dịch vụ SaaS đa người dùng, đăng nhập/phân quyền tổ chức, remote runner, tự động triển khai production, thanh toán, chợ plugin, AI Gateway tự điều phối tài khoản, tích hợp bên ngoài bắt buộc. Các tính năng trên có thể mở rộng nhưng không phải điều kiện nghiệm thu MVP.

### 1.4. Định nghĩa

| Thuật ngữ | Nghĩa |
|---|---|
| Project | Nhóm logic chứa nhiều repository có liên quan. |
| Repository | Git repository có thư mục local, default branch và cấu hình độc lập. |
| Task | Một yêu cầu nghiệp vụ, có phạm vi repo, Goal, cách thực thi và kết quả. |
| Goal | Objective, Scope, Acceptance Criteria và Constraints được version hóa. |
| Workflow | Mẫu quy trình nhiều bước Agent/check, có điều kiện chuyển bước. |
| Execution | Một lần chạy Task, liên kết Goal và Workflow snapshot cụ thể. |
| Step Run | Lần thực thi của một bước trong Execution; có attempt, trạng thái và evidence. |
| Evidence | Bằng chứng kiểm tra có nguồn gốc: log, exit code, diff, test report hoặc quyết định người dùng. |

## 2. Stakeholder và nguyên tắc

**User (operator):** Một kỹ sư phần mềm quản lý workspace local; người duy nhất có quyền duyệt Goal, mở rộng phạm vi, nghiệm thu thủ công hoặc dừng chạy.

**AI Agent:** Pi Runtime với cấu hình model, prompt, skills và tools; đề xuất nội dung hoặc thực hiện nhiệm vụ. Không là nguồn quyết định duyệt Goal hoặc hoàn thành Task.

**Task Manager:** Điều phối, lưu trạng thái, thực thi policy, phân bổ tài nguyên và đánh giá bằng chứng. Không xem câu trả lời tự khai của Agent là bằng chứng hoàn thành.

### 2.1. Ràng buộc kiến trúc

- Task Manager là công cụ độc lập có Web UI chạy local, phân phối qua npm/CLI; không yêu cầu login.
- Pi Agent (Node.js) là runtime thực thi độc lập; không xây dựng lại agent harness. Backend Rust giao tiếp với tiến trình Pi qua RPC JSONL trên stdin/stdout, thông qua Pi Adapter. Phiên bản Pi và contract RPC cụ thể phải được pin và kiểm chứng trước khi triển khai.
- Chỉ bind loopback mặc định; không coi không-login là cho phép truy cập từ mạng ngoài.
- **Công nghệ backend Rust + Axum đã được thống nhất.** Tokio quản lý async I/O, tác vụ và tiến trình Pi; SQLite + SQLx lưu trạng thái và queue; WebSocket truyền sự kiện; Git CLI và Git worktree quản lý repository/workspace. Frontend sử dụng Next.js + TypeScript.
- Lưu cục bộ không đồng nghĩa inference cục bộ: model provider bên ngoài có thể nhận nội dung được gửi. Phải hiển thị provider và chính sách dữ liệu khi chạy.

### 2.2. Technology stack

| Thành phần | Công nghệ đã chọn | Trách nhiệm |
|---|---|---|
| Frontend | Next.js, TypeScript | Web UI local, 4 màn hình quản lý; không chạy Agent hoặc Git trực tiếp. |
| Backend | Rust, Axum | HTTP API, domain state machine, approval gate, scheduler, orchestration và verification. |
| Async runtime | Tokio | Async I/O, concurrency, cancellation và quản lý tiến trình con (Tokio Process). |
| Agent runtime | Pi Agent trên Node.js | Thực thi Agent, model/tool/session; process riêng biệt gọi qua RPC JSONL. |
| Database | SQLite, SQLx | Persistent task/goal/approval/execution/audit, transaction và migration. |
| Task queue | SQLite-backed queue | Điều phối task persistent, atomic claim, retry và recovery; không bắt buộc Redis/broker bên ngoài. |
| Realtime | WebSocket | Truyền trạng thái và log từ backend tới frontend. |
| Repository management | Git CLI, Git worktree | Quản lý branch/workspace, isolation, diff và evidence. |
| Distribution | npm CLI + Rust binary | Khởi động ứng dụng local, phân phối binary theo OS/architecture; Pi và Node.js vẫn là runtime dependency. |

```mermaid
flowchart TD
  UI[Next.js UI] <-->|HTTP + WebSocket| API[Rust / Axum backend]
  API --> ORCH[Tokio scheduler and workflow engine]
  ORCH --> DB[(SQLite / SQLx)]
  ORCH --> GIT[Git CLI / worktree]
  ORCH <-->|RPC JSONL over stdin/stdout| PI[Pi Agent / Node.js process]
  PI --> LLM[Configured model provider]
```

Rust được lựa chọn nhằm giảm overhead của orchestration, kiểm soát tài nguyên và quản lý tiến trình đồng thời. Không giả định Rust làm tăng tốc inference của LLM. Cần benchmark CPU, RAM, độ trễ hàng đợi và cancellation ở mức concurrency thực tế theo NFR-07; chưa có số liệu benchmark xác nhận. Chi tiết cấu trúc crate/module, schema migration, API contract và packaging được mô tả trong tài liệu thiết kế kỹ thuật khi triển khai.

## 3. Mô hình nghiệp vụ

```mermaid
erDiagram
  PROJECT ||--o{ REPOSITORY : contains
  PROJECT ||--o{ TASK : owns
  TASK ||--|{ TASK_REPOSITORY : selects
  REPOSITORY ||--o{ TASK_REPOSITORY : referenced
  TASK ||--o{ GOAL_VERSION : proposes
  GOAL_VERSION ||--o| GOAL_APPROVAL : approved_by_user
  TASK ||--o{ EXECUTION : attempts
  GOAL_VERSION ||--o{ EXECUTION : governs
  WORKFLOW ||--o{ WORKFLOW_VERSION : versions
  WORKFLOW_VERSION ||--o{ EXECUTION : snapshots
  EXECUTION ||--|{ STEP_RUN : runs
  STEP_RUN ||--o{ EVIDENCE : produces
  AGENT ||--o{ STEP_RUN : performs
```

Một Task chỉ thuộc một Project và chọn ít nhất một repository thuộc Project đó. Single Agent được biểu diễn bằng pipeline một Agent và bước Verify Goal bắt buộc. Execution lưu Goal/Workflow snapshot bất biến; Task có thể có nhiều Execution lịch sử nhưng tối đa một lần chạy đang hoạt động. Một Goal version chỉ có một quyết định duyệt có hiệu lực cho phiên bản đó. Các khóa định danh nội bộ ổn định, độc lập với tên hiển thị.

### 3.1. Dữ liệu tối thiểu

| Entity | Thuộc tính chính |
|---|---|
| Project | id, name, timestamps, archivedAt |
| Repository | id, projectId, name, canonicalPath, defaultBranch, timestamps |
| Task | id, projectId, title, instruction, priority, repositoryRefs, mode, agentId hoặc workflowVersionId, status, effectiveGoalVersionId, createdAt |
| GoalVersion | id, taskId, version, objective, scope (repo IDs + giới hạn), acceptanceCriteria[] (id, mô tả, phương thức kiểm chứng, required), constraints[], revisionRequest, state, createdAt, contentHash |
| GoalApproval | goalVersionId, approvedAt, approvalSource (operator), contentHash |
| Agent | id, name, provider, model, systemPrompt, skillRefs, toolPolicy, configVersion |
| WorkflowVersion | id, workflowId, version, steps[], transitions[], retryPolicy, requiredChecks, createdAt |
| Execution | id, taskId, goalVersionId/hash, workflow snapshot, repo snapshots, status, runNumber, timestamps, cancelReason |
| StepRun | id, executionId, stepId, attempt, agentConfig snapshot, sessionId, timestamps, status, exitCode, failureReason |
| Evidence | id, stepRunId, criterionIds[], type, source, artifactRef, contentHash, result, createdAt |
| AuditEvent | id, eventType, actor, entityId, correlationId, payload, timestamp |

Repository snapshot gồm source branch, base commit SHA, workspace path, working branch và kết quả diff/commit SHA (nếu có). Không lưu API key ở entity/log/evidence.

## 4. Yêu cầu chức năng

Mức ưu tiên: **M** = bắt buộc MVP; **S** = nên có. Mỗi FR có điều kiện nghiệm thu có thể kiểm tra.

### 4.1. Projects và repository

| ID | Mức | Yêu cầu / điều kiện nghiệm thu |
|---|---|---|
| FR-P01 | M | Tạo, xem và chỉnh sửa Project; tên không rỗng, id ổn định. Project rỗng vẫn được phép tạo. |
| FR-P02 | M | Thêm, chỉnh sửa và gỡ liên kết repository trong chi tiết Project; lưu canonical path và default branch riêng. Từ chối path không tồn tại/không phải Git repository hoặc trùng canonical path trong Project; không xóa thư mục vật lý. |
| FR-P03 | M | Hiển thị tên, path, default branch, tình trạng truy cập repository; không tự clone hay thay đổi source branch khi chỉ đăng ký. |
| FR-P04 | M | Khi tạo Task, chọn từ một đến nhiều repo của Project; đổi Project phải xóa lựa chọn cũ. Server xác thực ownership và path. Chặn chạy nếu repo bị thiếu hoặc không có quyền. |
| FR-P05 | M | Không cho gỡ repo đang được Execution sử dụng; lưu snapshot vào lịch sử, không phá liên kết bằng chứng. [Đề xuất] archive thay hard-delete. |

### 4.2. Task và Goal

| ID | Mức | Yêu cầu / điều kiện nghiệm thu |
|---|---|---|
| FR-T01 | M | Người dùng nhập title, instructions, Project, repo, chọn Single Agent hoặc Workflow; [Đề xuất] priority mặc định Normal. Validate tất cả trường bắt buộc trước khi lưu. |
| FR-T02 | M | Sinh Goal draft từ yêu cầu và context chỉ đọc được cấp quyền. AI không được chỉnh sửa source repo trong bước đề xuất. Nếu thiếu thông tin cần đưa câu hỏi/giả định vào draft thay vì khẳng định. |
| FR-T03 | M | Goal có Objective, Scope, Acceptance Criteria và Constraints; mỗi tiêu chí có ID, cách kiểm chứng và required flag. Hiển thị đầy đủ cho người dùng. |
| FR-T04 | M | Task vào Awaiting Approval sau khi có draft hợp lệ. Không tạo execution sửa code, cấp worktree ghi hoặc chạy tool ghi trước khi duyệt Goal. Không thể bỏ qua gate qua UI, API, retry hay Workflow shortcut. |
| FR-T05 | M | Người dùng sửa trực tiếp hoặc yêu cầu AI điều chỉnh Goal; tạo version mới, giữ lịch sử, không tự duyệt phiên bản mới. |
| FR-T06 | M | Duyệt Goal là hành động explicit của operator. Xác thực version/hash hiện tại, ghi audit event và approval record. Mọi request approve stale bị từ chối. Agent không có quyền gọi API approve. |
| FR-T07 | M | Sau duyệt, Goal bất biến; đưa Task vào Queued. Scheduler chạy khi được phép và có slot; Manual Run mặc định; Auto Start chỉ khi người dùng chọn rõ ràng. |
| FR-T08 | M | Nếu cần đổi phạm vi sau khi duyệt, dừng/đưa run về điểm an toàn, tạo Goal version mới và yêu cầu duyệt lại. Mọi Execution tiếp theo dùng version mới; base commit, Agent/Workflow/check/policy và provider material là một phần Goal đã duyệt; run cũ vẫn truy vết được. |
| FR-T09 | M | Hỗ trợ lỗi generate/revision: lưu input, hiển thị lỗi, retry mà không tạo Goal giả hoặc cho chạy. |
| FR-T10 | M | Danh sách Task có tìm kiếm, lọc theo Project/trạng thái, run/stop/retry phù hợp trạng thái; xem chi tiết và logs. Hiển thị Goal version, tiến độ và workflow step hiện tại. |

### 4.3. Agent và Workflow

| ID | Mức | Yêu cầu / điều kiện nghiệm thu |
|---|---|---|
| FR-A01 | M | Cấu hình Agent: provider/model, system prompt, skills/tools, tool permission; có sẵn mẫu Developer, Reviewer, Tester. Không lưu bí mật vào prompt hoặc log. |
| FR-A02 | M | Tích hợp Pi qua adapter; tạo session theo step, truyền Goal, repo allowlist và input evidence, nhận event/tool call/response/exit, gửi cancel. Lỗi runtime được ánh xạ thành kết quả step rõ ràng. |
| FR-W01 | M | Tạo/chỉnh sửa Workflow tái sử dụng trong Settings, version hóa. Bước gồm id, tên, Agent hoặc check, input/output, timeout, bắt buộc/tùy chọn, điều kiện pass/fail. |
| FR-W02 | M | Kiểm tra Workflow hợp lệ: có điểm bắt đầu/kết thúc, Agent tham chiếu tồn tại, không có vòng lặp vô hạn; retry loop có giới hạn. Bắt buộc Verify Goal trước Completed. |
| FR-W03 | M | Tại Task, chọn Single Agent hoặc Workflow, snapshot version khi duyệt, kiểm tra lại khi chạy. Workflow chỉ tạo một Task cấp nghiệp vụ, không tạo Task độc lập cho mỗi step. |
| FR-W04 | M | Chạy tuần tự mặc định; [Đề xuất] hỗ trợ nhánh song song sau MVP hoặc khi repo locks cho phép. Step bắt buộc chỉ chạy khi dependency đạt yêu cầu. |
| FR-W05 | M | Mọi Agent nhận Goal version đã duyệt, scope, constraints và tiêu chí; nếu gặp mâu thuẫn/nguy cơ vượt scope thì yêu cầu operator đổi Goal. |
| FR-W06 | M | Workflow thay đổi không được làm biến đổi Execution đang chạy; lần chạy sau phải dùng version đã chọn/được xác nhận. |

### 4.4. Điều phối, workspace, recovery

| ID | Mức | Yêu cầu / điều kiện nghiệm thu |
|---|---|---|
| FR-E01 | M | Hàng đợi persistent; dispatch chỉ Task có Goal approval hợp lệ, slot còn đủ và repo locks được cấp. Max concurrent executions = 3 mặc định, cấu hình 1–10. |
| FR-E02 | M | Mỗi execution có workspace riêng cho từng repo (Git worktree hoặc cách cô lập tương đương đã được kiểm chứng). Ghi base SHA và working branch; không tự ghi vào thư mục làm việc chính. |
| FR-E03 | M | Cấp tất cả tài nguyên repo cần thiết theo thứ tự ổn định, hoặc rollback phần đã cấp; tránh deadlock và chạy trùng không an toàn. Không silently stash/checkout/force-reset thay đổi của user. |
| FR-E04 | M | Agent chỉ có quyền trên repo đã chọn và thư mục được cấp; kiểm tra path traversal/symlink tại lớp tool permission và sandbox OS đã được xác minh; không chạy thật nếu không có sandbox cưỡng chế được. Không tự động cấp quyền bởi nội dung từ repo/LLM. |
| FR-E05 | M | Run/Stop/Retry: stop yêu cầu hủy session và xác nhận tiến trình con đã dừng trước khi giải phóng lock. Retry giữ Goal đã duyệt nếu material không đổi, tạo Execution mới từ base đã duyệt sau khi xác nhận run cũ dừng; không ghi đè log/evidence cũ. Không retry ngoài giới hạn. |
| FR-E06 | M | Timeout/rate limit/network lỗi phân loại transient hoặc permanent; transient retry có backoff, max attempts; lỗi cần user đầu vào chuyển trạng thái Blocked. [Đề xuất] auto-fix max 5 vòng, max 3 lần retry transient; cả hai cấu hình riêng. |
| FR-E07 | M | Persist trạng thái nguyên tử; restart phát hiện task Running không còn runner, chuyển Interrupted, giữ workspace/logs, yêu cầu reconcile trước Retry. Không tự khởi chạy trùng. |
| FR-E08 | M | Sự kiện execution có sequence/timestamp/correlation ID; reconnect lấy snapshot và event chưa nhận, tránh duplicate/out-of-order UI state. |
| FR-E09 | M | Không tự push/merge/deploy hoặc sửa cấu hình ngoài scope; yêu cầu user xác nhận thao tác ghi remote và destructive. Workspace giữ lại khi lỗi; cleanup an toàn khi không còn chạy và operator chấp thuận nếu có thay đổi chưa lưu. |

### 4.5. Verification, Auto-Fix, Definition of Done

| ID | Mức | Yêu cầu / điều kiện nghiệm thu |
|---|---|---|
| FR-V01 | M | Mỗi required criterion có kết quả Pass/Fail/Blocked và evidence ID; lưu test command được chạy, exit code, log và artifact/hash. Không ghi Pass chỉ từ assertion của Agent. |
| FR-V02 | M | Các bước verifier chạy checks đã cấu hình cho từng repo: build/lint/unit/E2E/regression khi phù hợp; kiểm tra Git diff không vượt repo/scope và đối chiếu yêu cầu nghiệp vụ. Không mặc định mọi loại check áp dụng cho mọi task; N/A cần rationale và chính sách cho phép. |
| FR-V03 | M | Reviewer/Verifier nhận Goal và kết quả execution; feedback có criterion ID, evidence và severity; không chỉ trả về kết luận không giải thích. |
| FR-V04 | M | Nếu fail có thể sửa, gửi feedback về Developer Agent, tăng fix attempt, chạy lại các check bị ảnh hưởng và mandatory checks theo policy. Đạt giới hạn -> Failed; không tự giảm tiêu chí hoặc sửa Goal để qua kiểm chứng. |
| FR-V05 | M | Task chỉ Completed nếu Goal approval gắn đúng snapshot, tất cả required steps, mandatory checks và criteria Pass có evidence còn hiệu lực, không còn blocker chưa xử lý, mọi cổng manual review bắt buộc đã được operator duyệt. |
| FR-V06 | M | Manual acceptance nếu cần: hiển thị evidence, ghi quyết định người dùng, thời gian và phiên bản; reject đưa về Fixing/Blocked với lý do, không fake test evidence. |
| FR-V07 | M | Hiển thị summary cuối: Goal version, repo/branch, changes, step results, test results, outstanding risks và đường dẫn artifact. Không khẳng định không còn lỗi. |

### 4.6. Chat, settings và lưu trữ

| ID | Mức | Yêu cầu / điều kiện nghiệm thu |
|---|---|---|
| FR-C01 | M | Chat với Agent theo Project/repo context được chọn; lịch sử local, có cancel. Chat không được bypass workflow Goal gate để thực thi thay đổi của Task. MVP Chat chỉ đọc context đã chọn; muốn thay đổi source cần tạo Task và duyệt Goal. |
| FR-S01 | M | Settings gồm General, Agents, Workflows. Cấu hình concurrency, runtime/provider, timeout, retry/fix limit, theme; validate trước khi lưu. |
| FR-S02 | M | Lưu task, Goal versions/approval, execution, audit và logs cục bộ; hỗ trợ restart và truy xuất lịch sử. Provider credentials giữ trong OS keyring hoặc file secrets có quyền hạn chế, không tiếp xúc UI sau khi lưu. |
| FR-S03 | S | Export kết quả Task (Goal, evidence và summary) dạng Markdown/JSON; cho phép cấu hình retention logs, bảo vệ evidence còn tham chiếu. |

## 5. Trạng thái và luồng thực thi

```mermaid
stateDiagram-v2
  [*] --> Draft
  Draft --> GeneratingGoal: submit
  GeneratingGoal --> AwaitingApproval: valid proposal
  GeneratingGoal --> Draft: generation failed
  AwaitingApproval --> GeneratingGoal: request revision
  AwaitingApproval --> AwaitingApproval: edit/new version
  AwaitingApproval --> Queued: approve current version
  Queued --> Running: dispatch eligible
  Queued --> Stopped: cancel
  Running --> Verifying: execution steps passed
  Running --> Fixing: correctable failure
  Running --> Blocked: requires operator
  Verifying --> Fixing: failed criterion and budget remains
  Fixing --> Verifying: repair complete
  Fixing --> Failed: budget exhausted
  Verifying --> AwaitingAcceptance: manual review required
  AwaitingAcceptance --> Fixing: reject
  AwaitingAcceptance --> Completed: accept and required checks pass
  Verifying --> Completed: all required gates pass
  Verifying --> Failed: nonrecoverable failure
  Running --> Stopped: cancelled and confirmed
  Running --> Interrupted: runner lost
  Interrupted --> Queued: reconcile and retry
  Stopped --> Queued: retry approved goal
  Failed --> Queued: explicit new run with budget
  Blocked --> AwaitingApproval: scope revision
  Blocked --> Queued: issue resolved without scope change
  Completed --> [*]
```

Trạng thái nội bộ dùng enum ổn định; UI hiển thị văn bản ngắn gọn. Dừng/interrupt cũng áp dụng cho Fixing và Verifying. Chuyển trạng thái phải được validate server-side và ghi audit event. Trạng thái Completed là terminal cho Task và Execution; thay đổi yêu cầu mới tạo Task khác. Retry thất bại sau giới hạn cần quyết định operator và execution/attempt mới được ghi lại.

### 5.1. Use case chính — Create Task to complete

**Tiền điều kiện:** Project có ít nhất một repository hợp lệ; Agent/workflow được cấu hình.

1. User điền Task, chọn danh sách repo và execution mode.
2. Task Manager tạo Task, gọi Pi trong chế độ đọc được giới hạn để đề xuất Goal.
3. User xem Goal; chỉnh sửa hoặc yêu cầu revision nếu cần. Chưa duyệt thì không có code execution.
4. User duyệt version hiện tại. Hệ thống atomically lưu approval và đưa Task vào queue.
5. Scheduler đối chiếu snapshot Goal/Workflow/Agent/repo config đã duyệt, cấp workspace/lock từ base SHA đã duyệt, chạy từng bước.
6. Reviewer và verifier kiểm tra, lưu evidence; nếu không đạt, auto-fix/recheck trong policy.
7. Đạt mọi cổng thì Completed; nếu chưa, Failed hoặc Blocked/Awaiting Acceptance tương ứng.
8. User xem summary, diff/test evidence/log, quyết định merge/push riêng nếu cần.

**Ngoại lệ:** Goal tạo lỗi → retry; Agent timeout → retry theo policy; thử truy cập repo ngoài scope → deny và log; repo chuyển branch/bị mất → block/revalidate; process chết → Interrupted; user đổi scope → duyệt Goal version mới.

### 5.2. Workflow mặc định [Đề xuất]

```mermaid
flowchart TD
  A[Approved Goal] --> B[Developer]
  B --> C[Reviewer]
  C --> D[Tester]
  D --> E[Verify Goal]
  E --> F{All required evidence passes?}
  F -->|Yes| G[Completed or manual acceptance]
  F -->|No, budget available| H[Developer fix]
  H --> C
  F -->|No, exhausted or blocked| I[Failed or Blocked]
```

Mẫu Implement & Review: Developer → Reviewer → Tester → Verify Goal. Mẫu Quick Bug Fix: Developer → Tester → Verify Goal. Workflow có thể thêm Planner sau approval; Goal proposal trước approval luôn chỉ đọc, không phụ thuộc Planner của execution pipeline.

## 6. Giao diện (UI contract)

Chỉ bốn menu. Không có Dashboard thống kê, trang logs riêng hoặc menu repository riêng.

| Màn hình | Yêu cầu |
|---|---|
| Tasks (default) | Danh sách Task, search/filter, Project + repo, execution, status, duration, actions; New Task ở header. |
| Create Task | Title, project, multi-select repos, mode, Agent/Workflow, instructions; Generate Goal (không Run). |
| Task detail | Drawer/chi tiết chứa Goal/version/history, trạng thái approval, execution steps, pass/fail evidence và logs (progressive disclosure). Approve, edit/request revision trước chạy; run/stop/retry phù hợp trạng thái. |
| Projects | Danh sách Project, số repo/task; detail quản lý repo path/branch, thêm/sửa/gỡ liên kết, tạo Task trong Project. |
| Chat | Phiên hội thoại, chọn contextual scope, message input, cancel; không có task mutation ngầm. |
| Settings | Tabs General, Agents, Workflows. Cấu hình runtime, model, policy và các mẫu workflow. |

Dark/Light mode, trạng thái không dựa riêng vào màu sắc, keyboard navigation, feedback validation/loading/error. Người dùng có thể xem chính xác Goal đang được phê duyệt trước thao tác chạy.

## 7. Yêu cầu phi chức năng

| ID | Mức | Điều kiện |
|---|---|---|
| NFR-01 | M | Local-first: không gửi nội dung ra network ngoài provider/công cụ được cấp phép; không login mặc định, bind loopback, chống cross-origin request và DNS rebinding/Host lạ. |
| NFR-02 | M | Least privilege: validate scope server-side; tách approval API khỏi Agent tool surface; không cho prompt/code repo override policy; không shell-inject path, không log secrets. Sandbox và permission policy được kiểm thử. |
| NFR-03 | M | Durability: transaction cho approval/enqueue và trạng thái quan trọng; crash recovery, duplicate event/dispatch idempotence; không mất audit hoặc tự báo Completed khi kết quả không rõ. |
| NFR-04 | M | Observability: log và evidence correlation theo task/execution/step, timestamp và attempt; giới hạn kích cỡ log, redaction credentials; không chứa chain-of-thought riêng tư. |
| NFR-05 | M | Isolation: một execution không sửa working directory chính hoặc repo ngoài scope; kiểm thử repo locks và path canonicalization trên macOS/Linux. |
| NFR-06 | M | Usability: 4 menu, không cần build dashboard để quản lý Task; các action quan trọng có label và keyboard focus; thông báo lỗi có hướng xử lý. |
| NFR-07 | S | [Đề xuất] trên máy dev phổ thông, với 1.000 task local, list/filter p95 ≤ 300 ms; event updates p95 ≤ 1 s sau khi server nhận; không tính latency LLM. Benchmark ghi rõ máy và dữ liệu. |
| NFR-08 | M | Installation: npm CLI cung cấp start/stop hoặc foreground process, phân phối Rust backend binary theo nền tảng và kiểm tra Pi/Node.js runtime đã cài đặt, đúng phiên bản hỗ trợ; báo lỗi rõ nếu thiếu dependency. [Đề xuất] macOS/Linux trước, Windows tùy khả năng Pi và sandbox. |
| NFR-09 | M | Maintainability: tách domain/task state machine, persistence, orchestration, Pi adapter, verification, UI; mockable adapter và typed contracts. Migration DB có kiểm thử và backup/recovery. |

## 8. Ranh giới tích hợp [Đề xuất]

API local cần các operation tương ứng với FR, không khóa chi tiết transport: Project CRUD, Repository CRUD, Task create/list/detail, Goal proposal/revision/approval, Run/Stop/Retry, Step/evidence query, Workflow/Agent CRUD/version, Chat/session, event stream. Mỗi mutation có idempotency/concurrency guard khi phù hợp; approval nhận goalVersion + contentHash, không nhận chỉ taskId kèm boolean.

Pi adapter Rust quản lý lifecycle tiến trình Pi/Node.js qua Tokio Process và RPC JSONL: session, prompt với Goal snapshot, stream events, tool policy, cancel, exit/result. stdout dành cho protocol, stderr dành cho diagnostics; phải xử lý framing, timeout, phiên bản protocol và lỗi tiến trình. Việc cancel tiến trình con phải được xác nhận trước khi giải phóng lock. Kiểm chứng tài liệu chính thức của phiên bản Pi trước khi triển khai; không giả định Pi tự có tất cả chức năng orchestration/sandbox.

## 9. Nghiệm thu MVP

| Test ID | Liên kết | Given / When / Then |
|---|---|---|
| AC-01 | FR-P01–P04 | Project có frontend/backend/docs; tạo Task chọn frontend+backend → lưu đúng hai repo, không cấp docs. |
| AC-02 | FR-T02–T04 | Tạo Task hợp lệ → draft Goal có 4 nhóm nội dung, Awaiting Approval; gọi Run/API trực tiếp trước duyệt → từ chối, không có tool ghi. |
| AC-03 | FR-T05–T06 | Sửa draft v1 → v2; duyệt v1 stale → từ chối; duyệt v2 → ghi approval và queue duy nhất. |
| AC-04 | FR-T07–T09 | Sửa approved Goal → từ chối mutation; yêu cầu scope revision → phiên bản mới, không chạy đến khi duyệt lại; generation fail → không bypass. |
| AC-05 | FR-W01–W06 | Chọn workflow 3 Agent → một Task với 3 steps + Verify Goal; update Workflow trong run không đổi snapshot; single Agent cũng có Verify Goal. |
| AC-06 | FR-E01–E04 | Queue vượt concurrency → không vượt slot; lỗi cấp repo 2 → rollback repo 1; symlink ngoài scope → deny. Source working tree không thay đổi. |
| AC-07 | FR-E05–E08 | Stop → child process kết thúc trước unlock; restart giữa run → Interrupted/reconcile; retry không tạo duplicate run hay mất lịch sử. |
| AC-08 | FR-V01–V05 | Reviewer báo pass nhưng build exit code khác 0 → không Completed. Thiếu evidence required → không Completed. Fail fix loop tới giới hạn → Failed. |
| AC-09 | FR-V05–V07 | Mọi required criteria/evidence/pass + manual acceptance nếu yêu cầu → Completed, summary truy vết đúng repo/Goal. |
| AC-10 | FR-C01, FR-S01–S03 | Settings và session persist qua restart; chat read-only không ghi task; logs/evidence không chứa secret đã cấu hình. |
| AC-11 | NFR-01–NFR-06 | Host/origin trái phép bị từ chối; Agent không gọi approval; xem lịch sử bằng bàn phím; không phụ thuộc màu; audit recovery. |
| AC-12 | NFR-07–NFR-09 | Benchmark và integration tests trên nền tảng mục tiêu, ghi rõ giới hạn; Pi adapter contract test với phiên bản pin. |

**Phân lớp test:** unit state machine/Goal/policy; integration SQLite/locks/worktree/Pi adapter; E2E UI create → approve → run → verify → complete và mọi negative gate; recovery tests kill process/restart; security tests scope/credential leakage. Dùng fixture repo, model adapter giả cho CI; chạy smoke với Pi thật riêng khi có credentials hợp lệ.

## 10. Phân kỳ triển khai và vấn đề mở

| Giai đoạn | Kết quả |
|---|---|
| POC (hiện tại) | 4 menu, mock project/repo, Goal version/approve, workflow selection & simulated steps, chat, settings. |
| MVP-1 | Domain model, SQLite + lifecycle, project/repo, Goal approval gate thật, local API và UI. |
| MVP-2 | Pi adapter, queue/recovery, repo isolation, event stream, Agent/workflow execution. |
| MVP-3 | Verify Goal evidence, retry/auto-fix, approval/permission tests, packaging và smoke Pi thật. |

Cần chốt khi triển khai: phiên bản Pi và contract RPC JSONL; phiên bản Rust/Axum/Tokio/SQLx, cơ chế đóng gói frontend production và binary đa nền tảng; chính sách tool/sandbox trên từng OS; cách chọn và chuẩn hóa các check theo repo; policy commit/push/merge; retention/backup; giới hạn timeout/token/cost. Không được diễn giải POC là bằng chứng kiểm chứng tích hợp thật.

Chi tiết quyết định triển khai, state transitions, contract API, snapshot/verification và giới hạn được thống nhất trong [TDD](TDD.md) và [Execution contract](contracts/EXECUTION_CONTRACT.md); M0 phải chứng minh runtime/sandbox trước khi chạy thật.

## 11. Ranh giới POC

Mã nguồn `poc/` là HTML/CSS/JS browser-local và không chạy model, Git, SQLite hay OS sandbox. Goal sinh bằng template, kết quả từng step được người dùng mô phỏng Pass/Fail. POC minh họa luồng duyệt và kiểm chứng, không xác nhận các FR/NFR production. Các yêu cầu production nêu trên chưa được nghiệm thu; các giá trị [Đề xuất] cần operator xác nhận.
