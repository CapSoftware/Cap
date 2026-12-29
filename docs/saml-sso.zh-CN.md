[English](saml-sso.md) | 简体中文

# SAML SSO

Cap 将 WorkOS Single Sign-On 与其现有的 NextAuth 会话结合使用。每个 Cap 组织都有自己付费的 SSO 权益，以及一个明确的 WorkOS 组织映射。SSO 计费独立于 Cap Pro 席位和 Signed BAA 附加服务。

## 客户流程

1. 组织所有者打开 **Settings → Organization → Security & Compliance**，购买按月计费的 SAML SSO 附加服务。现有订阅用户会自动使用其当前的 Stripe 计费货币，无需选择货币。没有当前订阅的所有者可以选择已配置的 USD、GBP 或 EUR 金额。结账会在打开支付会话之前再次验证所有者的计费货币。
2. 付款确认后，所有者和管理员可以使用 **Verify domain**。Cap 会创建或复用该组织的 WorkOS 组织，并打开托管的域名验证流程。域名已验证的组织会跳过这一步。
3. 域名验证后，**Set up SAML SSO** 会打开 WorkOS 的 SSO 设置流程，供 IT 管理员配置身份提供商。如果需要验证其他域名，**Verify domains** 仍然可用。仅付款绝不会验证域名。
4. 团队成员在登录页面选择 SAML SSO，输入其工作邮箱/域名，或通过组织的登录链接进入。IdP 发起的对 `/login?connection_id=...` 的访问会启动相同的受保护授权流程。
5. 登录成功会关联已验证的身份，并将用户添加到该特定的 Cap 组织。新成员获得 `member` 角色，不占用 Pro 席位。现有角色、席位和默认组织会被保留；SSO 组织会成为当前活跃组织。

现有 Cap 账户可以使用 `/login?sso=1` 明确进入 SSO。组织和 IdP 登录链接在已登录状态下也能使用，但 SSO 身份不能绑定到另一个当前已登录的账户。该用户必须先退出登录。

## 配置

在部署环境中设置这些仅供服务器使用的变量：

| 变量                                         | 要求                                                                                 |
| -------------------------------------------- | ------------------------------------------------------------------------------------ |
| `WORKOS_API_KEY`                             | 一个适用于目标 WorkOS 环境的有效密钥。                                               |
| `WORKOS_CLIENT_ID`                           | 来自同一环境的客户端 ID。                                                            |
| `WEB_URL`, `NEXTAUTH_URL`                    | 规范的 HTTPS 部署源站。                                                              |
| `NEXTAUTH_SECRET`                            | 现有的强会话密钥；同时用于签署短期有效的 SSO 意图。                                  |
| `STRIPE_SECRET_KEY`, `STRIPE_WEBHOOK_SECRET` | 匹配的 Stripe 环境和 webhook 端点凭据。                                              |
| `STRIPE_SAML_SSO_PRICE_ID`                   | 可选的生产环境覆盖项；单独的测试/开发 Stripe 价格需要此项。                          |

默认生产价格是 `price_1UBJpTFJxA1XpeSsQmAOhibr`。其支持的货币金额从 Stripe 读取，不会在浏览器中换算。旧版 SAML 价格仍会被识别，不会升级或重新定价现有订阅。在生产环境之外，请使用按月计费、数量为一的测试价格和测试 Stripe 密钥；生产价格 ID 在 Stripe 测试模式中不存在。

为同一环境配置 WorkOS 重定向设置：

| 用途                                  | 生产 URL                                                  |
| ------------------------------------- | --------------------------------------------------------- |
| OAuth callback / redirect URI         | `https://cap.so/api/auth/callback/workos`                 |
| SSO sign-in / initiate-login endpoint | `https://cap.so/login`                                    |
| Admin Portal return/success base      | `https://cap.so/dashboard/settings/organization/security` |

Cap 提供组织范围的 Admin Portal 返回和成功 URL。API 生成的链接是短期有效的 bearer 能力，应立即打开，绝不要存储或记录日志。使用 HTTPS 预览源站进行完整的 Admin Portal 测试。

配置 Vercel Firewall SDK 规则 `rl_auth_sso_start`，例如每个 IP 每分钟 20 次尝试。当规则缺失或防火墙不可用时（包括自托管部署），共享的速率限制辅助工具会回退到每个服务器实例内每个 IP 每分钟 100 次尝试的进程内限制。自托管部署仍应提供边界防护。

## 计费与恢复

`organization_sso` 存储组织、购买者、Stripe 客户/订阅、付款确认的访问周期，以及一个持久的结账预留。只有所有者可以购买或管理计费。所有者和管理员可以配置 WorkOS；成员不能获取 Admin Portal 链接。

货币受所有者的 Stripe 客户约束，而不是由某个选定的产品或缓存的 Pro 订阅引用决定。[Stripe 不允许一个客户同时拥有不同货币的活跃订阅](https://docs.stripe.com/invoicing/multi-currency-customers)。因此，该客户上所有非终止状态的订阅都会参与货币选择，包括其他附加服务。支持同一货币的多个产品；已取消和 incomplete-expired 的历史订阅会被忽略。当前货币冲突时需要支持团队协调，而不是猜测应收取哪种货币。

权益要求有一个受支持的 SAML 订阅，以及一张属于该订阅和该项目的已付发票行。活跃访问在确认的已付截止日期结束。之前已付款的 `past_due` 订阅有七天宽限期；未付款、incomplete、trialing、已取消和已过期的订阅不授予访问权限。预定的周期结束取消会在已付周期内保持访问。

Stripe webhook 以及设置/登录刷新会协调当前的 Stripe 状态，而不是信任事件顺序。SSO 订阅会在 Pro/BAA 处理之前单独路由，包括那些已在数据库中绑定、但 Stripe 元数据后来发生变化的订阅。续费使用匹配的已付发票周期。重试失败会返回非成功响应，以便 Stripe 重新投递。

结账重试会复用已持久化的尝试和 Stripe 幂等键。货币变更会在创建另一次尝试之前使确切的先前开放会话过期。不确定的响应绝不会悄悄启动另一笔付款。超过 23 小时且没有已知 Stripe 会话的预留需要支持团队协调，因为 Stripe 可能会清理幂等键。在找到先前的付款/会话或证明其不存在之前，不要清除此类预留。

对于之前已付款但未关联的客户：

1. 独立识别确切的 Cap 所有者和组织。仅邮箱域名匹配是不够的，也不得批量加入现有域名用户。
2. 验证 Stripe 订阅/客户、受支持的 SAML 价格、数量、已付发票和已付截止周期。保留约定的价格。历史付款链接客户可能与所有者的 Pro 客户不同。
3. 验证确切的 WorkOS 组织及其域名证明。不要采用名称相似的组织，也不要根据不受信任的请求将待处理域名标记为已验证。
4. 在模式和安全的 webhook 代码部署后，创建明确的 `organization_sso` 绑定并设置 `organizations.workosOrganizationId`，然后协调订阅。使用 compare-and-set 谓词并验证生成的行。
5. 如果旧 webhook 覆盖了所有者的 Pro 引用，在恢复这些字段之前，独立验证原始 Pro 订阅、客户和席位数量。绝不要将 SAML 订阅放入用户的 Pro 订阅字段中。

新的 WorkOS 组织使用 Cap 组织 ID 作为 `externalId`。明确验证过的旧版映射可以保留其现有的 WorkOS external ID。计费所有权/客户变更需要支持团队协调；应用程序拒绝悄悄将先前的付款转移给不同的付款人。当旧的仅 Pro webhook 仍在部署时，不要向旧版订阅添加 SSO 元数据。

## 安全边界

授权启动会将 Cap 组织、WorkOS 组织、连接、当前用户和安全的返回路径签署到一个十分钟有效的 HttpOnly cookie 中。NextAuth 还会验证 OAuth state 和 PKCE。回调会检查原始 WorkOS 个人资料 ID、实时连接状态、已验证的邮箱域名、现有账户绑定和已付款组织，然后才签发会话。

WorkOS 授权仅接收已验证的 `connection` 选择器。其 `connection`、`organization` 和 `provider` 选择器是互斥的；组织所有权仍绑定并在 Cap 的已签署意图中验证，而不是向提供商请求添加第二个选择器。

成员开通是事务性的且可重复的，使用组织/用户行锁和确定性的 WorkOS 账户键。只有 SSO 组织的邀请会被接受。SSO 创建的用户在注册期间不会获得无关的个人组织或 Stripe 客户。成员资格会在会话令牌签发之前提交。

不明确的默认连接会阻止基于域名的发现，但设置仍可访问以进行修复；明确的活跃 IdP 连接仍会针对映射的组织进行检查。设置和登录会直接查询 WorkOS，因此禁用/重置连接无需连接 webhook 缓存即可被识别。

SAML SSO **不**强制仅 SSO 登录，也不提供 SAML 单点退出。标准 Cap 登录仍然可用。不要将这些呈现为已交付的企业控制。取消开通和会话撤销来自目录同步，如下所述。

## 目录同步 (SCIM)

目录同步是在 SAML SSO 之上的单独附加服务，在 USD、GBP 和 EUR 中每月价格为 200，并使用 WorkOS Directory Sync。当所有者或 SSO 计费客户拥有一个包含 `STRIPE_SCIM_PRICE_ID` 且其 `metadata.organizationId` 是该组织的 `active` 或 `past_due` Stripe 订阅时，组织即享有权益。该附加服务由团队销售，因此在创建订阅时设置该元数据。将 SCIM 价格放在其自己的订阅上并设置 `metadata.type = "scim"`，或作为 Signed BAA 订阅上的额外行。绝不要将其添加到 SAML SSO 订阅中：SSO 计费要求单行，添加后会将 SSO 标记为未付款，因此那里的 SCIM 行不算数。独立的 SCIM 订阅及其发票由 Stripe webhook 确认，不触及 Pro，而带有额外 SCIM 行的 Pro 订阅仍算作 Pro。将 `STRIPE_SCIM_PRICE_ID` 设置为测试模式价格，即可使用 Stripe 测试密钥试用付费流程。该组织还需要活跃的 SSO 权益和至少一个已验证的 WorkOS 域名。然后所有者和管理员在 **Settings → Organization → Security & Compliance** 下打开 **Directory sync**，这会以 `dsync` 意图打开 WorkOS Admin Portal。没有该附加服务时，卡片会显示价格和联系链接，同步不会执行任何操作。

Cap 协调状态而不是重放事件。同步会读取 WorkOS 组织、其目录以及每个 `active` 目录的每个用户，然后将该列表与 `directory_users` 进行比较，后者是 Cap 已关联到 Cap 账户的目录用户表：

- 邮箱位于已验证域名上的活跃目录用户会被关联到具有该邮箱的 Cap 账户，或关联到新账户，并作为 `member` 添加到组织，不占用 Pro 席位。现有账户保留其名称、活跃组织和其他成员资格。未验证域名上的用户会被跳过。
- 已停用或从活跃目录中缺失的已关联用户，其关联会被标记为不活跃，并通过与手动移除相同的辅助工具从组织中移除（释放席位、空间成员资格、邀请）。如果该同步移除了其成员资格且邮箱位于已验证域名上，Cap 还会撤销该用户的 web 会话、桌面和移动密钥、CLI 代理密钥以及 MCP 令牌。账户和内容绝不会被删除。
- 只有已关联的用户会被管理。从未关联到目录用户的成员绝不会被移除。组织所有者绝不会被移除或退出登录。
- 在 Cap 中移除已关联成员是持久的。同步不会重新添加仍在目录中被分配但不再是成员的人，SSO 也不会让他们重新进入。在 Cap 中再次邀请他们，或在目录中停用并重新添加他们，可恢复访问。
- SSO 登录不会重新添加不再是成员的目录关联人员，无论是目录还是管理员移除了他们，即使 IdP 仍通过 SAML 允许他们进入。待处理的 Cap 邀请会让他们的下一次 SSO 登录通过。
- 仍通过另一个活跃目录用户关联的用户会保持成员身份。
- 非 `active` 的目录（已断开连接、凭据无效、正在删除）、失效的 SSO 计费和失效的 SCIM 附加服务会暂停同步。它们都不会移除任何人。
- 如果一次同步会移除至少 10 名已关联成员且超过其中 20%，移除会被暂缓并显示在设置中。所有者或管理员通过 **Remove N members** 确认。批准有效期为一小时，最多涵盖显示的 N 人。更大的移除会再次被暂缓。

`POST /api/webhooks/workos` webhook（任何 `dsync.*` 事件）和打开门户仅请求同步。`/api/cron/directory-sync` cron 每分钟运行，运行请求的同步，并每 15 分钟刷新每个被跟踪的组织。因此，目录事件的突发每个组织每分钟最多花费一次同步，错过的 webhook 只会延迟变更。`organization_directory_sync` 上的租约使每个组织一次只能运行一个同步。在添加成员时达到时间预算的同步会停止，并由下一次 cron 运行恢复。目录必须在一次运行内可读（大约 50,000 名用户）。如果具有完整预算的运行无法读取它，同步会记录错误并在一小时后重试。仅剩部分 cron 预算的运行则在下一次运行恢复，cron 不会启动剩余时间少于一分钟的组织。其他失败的同步在两分钟后重试。计划在 `apps/web/vercel.json` 中定义。Vercel 之外的部署必须每分钟使用 `Authorization: Bearer $CRON_SECRET` 调用 `GET /api/cron/directory-sync`，否则 webhook 请求的同步永远不会运行。

Webhook 使用 `WORKOS_WEBHOOK_SECRET` 和五分钟容差，针对原始正文验证 `WorkOS-Signature` HMAC。它仅使用事件来查找组织，然后请求同步，因此重放或重新排序的事件无法改变成员资格。在 `https://cap.so/api/webhooks/workos` 配置一个 WorkOS webhook 端点用于 `dsync.*` 事件，并将其签名密钥设置为 `WORKOS_WEBHOOK_SECRET`。没有密钥时，webhook 返回 503，15 分钟 cron 刷新会保持目录同步。

迁移 `0052_directory_sync` 添加 `organization_directory_sync` 和 `directory_users`。它是增量式的，必须在应用程序变更之前部署。`apps/web/__tests__/integration/directory-sync-database.test.ts` 针对 MySQL 涵盖同步，遵循与 SSO 数据库测试相同的 `CAP_SSO_TEST_DATABASE_URL` 规则。

## 上线与验证

在应用 `0041_saml_sso` 之前，暂停对 WorkOS 组织绑定的变更，并在确切目标数据库的主连接上运行此只读预检：

```sql
SELECT COUNT(*) AS duplicate_mapping_groups
FROM (
	SELECT workosOrganizationId
	FROM organizations
	WHERE workosOrganizationId IS NOT NULL
	GROUP BY workosOrganizationId
	HAVING COUNT(*) > 1
) AS duplicate_mappings;
```

结果**必须在任何模式部署之前立即为零**。这会检查所有组织，包括墓碑行和空字符串绑定，因为唯一约束也适用于它们。如果查询失败或返回非零计数，在应用任何迁移 DDL 之前停止。独立验证冲突的 Cap 和 WorkOS 身份，并使用 compare-and-set 更新协调其绑定；绝不要自动删除、合并或重新分配组织。协调后重复查询，并保持绑定写入暂停，直到唯一约束安装完成。

该关卡通过后，在应用程序变更之前部署增量迁移。协调现有映射的组织，而不是悄悄授予它们未付款的访问权限。一个环境中或较早时间的成功预检并不授权另一次部署。不要作为测试的一部分将模式直接推送到共享的本地或生产数据库。

迁移是使用 `bun run db:generate --name=saml_sso` 从 `packages/database/schema.ts` 生成的。将生成的 SQL 及其快照/日志元数据一起提交；不要手动编辑 SQL。迁移 `0041` 遵循现有的 recording-jobs 迁移并保留其快照祖先关系。

重点测试位于 `apps/web/__tests__/unit/sso-*.test.ts`，与现有的 auth、mobile、Pro、BAA 和 webhook 回归套件并列。`apps/web/__tests__/integration/sso-database.test.ts` 使用实际的 MySQL，要求 `CAP_SSO_TEST_DATABASE_URL` 指向名为 `cap_sso_*`、具有生成模式的本地、会话范围数据库。它拒绝生产/非本地 URL，并保留其合成夹具以供检查。

在启用客户之前，在候选部署上验证真实的 WorkOS 流程：所有者购买/确认、管理员设置和域名验证、SP 发起和 IdP 发起的登录、新成员、现有账户、重复/并发登录、错误域名/组织拒绝，以及原生应用返回。在 Stripe 测试模式中检查取消、续费失败、webhook 重试和 Pro/BAA 隔离。单元测试、mock 和本地数据库测试不能证明实时 IdP 往返。

## WorkOS 参考资料

- [SSO 快速入门](https://workos.com/docs/sso)
- [Authorization URL API 和连接选择器](https://workos.com/docs/reference/sso/get-authorization-url)
- [登录流程](https://workos.com/docs/sso/login-flows) 和 [重定向 URI](https://workos.com/docs/sso/redirect-uris)
- [组织域名和个人资料验证](https://workos.com/docs/sso/domains)
- [Admin Portal](https://workos.com/docs/admin-portal) 和 [域名验证](https://workos.com/docs/domain-verification)
- [JIT 开通](https://workos.com/docs/sso/jit-provisioning)
- [Directory Sync](https://workos.com/docs/directory-sync) 和 [处理不活跃用户](https://workos.com/docs/directory-sync/handle-inactive-users)
- [SSO 测试](https://workos.com/docs/sso/test-sso) 和 [上线清单](https://workos.com/docs/sso/launch-checklist)
- [SAML 安全](https://workos.com/docs/sso/saml-security) 和 [单点退出](https://workos.com/docs/sso/single-logout)
