# environments/ldap —— LDAP 真库测试矩阵（M50 Task 9）

osixia/openldap 2.6.15 单容器：宿主 `127.0.0.1:1389` 明文 LDAP，
bootstrap ldif 预置两终端用户 + 一服务账号（见 `bootstrap.ldif` 头注释）。

与 pg17-all @15436 / neo4j @17687 并列的第三张测试矩阵；`lingtai-server`
真库用例（`tests/ldap_real.rs`）与 CLI e2e（`tests/bin_e2e.rs`）经
`LINGTAI_TEST_LDAP_URL`（缺省 `ldap://127.0.0.1:1389`）指向本容器。
**容器不常驻**（与 PG 矩阵惯例不同——LDAP 矩阵只有跑真库用例时才需要）：
跑前起、跑完 down，不占端口。

## 起停 / 重置

```bash
# 起（跑真库用例前）
docker --context colima-dev compose -f environments/ldap/docker-compose.yml up -d
docker --context colima-dev ps   # 等 lingtai-openldap-test 变 (healthy)

# 冒烟（2.x 缺省 ACL 禁匿名读，探测须带凭证——本机无 ldapsearch 客户端时
# 统一 docker exec 进容器跑）：
# ① 直绑形态：alice 的 simple bind 应回显 DN（rc=0）
docker --context colima-dev exec lingtai-openldap-test \
  ldapwhoami -x -H ldap://localhost:389 \
  -D uid=alice,ou=people,dc=lingtai,dc=test -w alicepass
# ② 搜索形态：服务账号 bind + (uid=bob) 唯一命中
docker --context colima-dev exec lingtai-openldap-test \
  ldapsearch -x -H ldap://localhost:389 \
  -D cn=lingtai-svc,ou=svc,dc=lingtai,dc=test -w svcpass \
  -b ou=people,dc=lingtai,dc=test '(uid=bob)' dn

# 停 = 完整重置（数据在容器 fs，无 named volume；下次 up 重导 ldif）
docker --context colima-dev compose -f environments/ldap/docker-compose.yml down
```

## 在工作树里起（2026-12-13 实测的两个坑）

- **`bootstrap.ldif` 是从 compose 文件所在目录挂的单文件**。工作树放在 colima
  不共享的路径下（本机是 `/private/tmp`）时，VM 里看不到这个文件，Docker 把挂载源
  建成一个空目录——容器能起、日志里也写着「Load … custom LDIFs」，但目录里只有
  根条目，健康检查一直 `unhealthy`。核法：`docker exec <容器> ls -la
  /container/services/openldap-bootstrap/assets/ldif/data/custom/`，`lingtai.ldif`
  是目录就是这个问题。绕法：加一份 override 文件，把挂载源改成 `$HOME` 下同一份
  ldif 的路径（主检出的 `environments/ldap/bootstrap.ldif`，先比 md5）。
- **已有同名容器时 `up -d` 报 `Conflict. The container name "/lingtai-openldap-test"
  is already in use`**：那个容器属于别的 compose 项目（`docker inspect` 看
  `com.docker.compose.project`）。要么带同一个 `-p`，要么 override 里换一个
  `container_name`、用自己的 `-p` 起，跑完 `down` 掉自己那个。不要顺手 `rm` 不是
  自己建的容器。

## 端口与账号

| 项 | 值 |
|---|---|
| 端口 | `127.0.0.1:1389` → 容器 389（明文，无 TLS） |
| 基础后缀 | `dc=lingtai,dc=test` |
| 目录管理员 | `cn=admin,dc=lingtai,dc=test` / `admin`（ldapadd/ldapmodify 排错用） |
| alice（直绑形态） | `uid=alice,ou=people,dc=lingtai,dc=test` / `alicepass` |
| bob（搜索形态） | `uid=bob,ou=people,dc=lingtai,dc=test` / `bobpass` |
| 服务账号（搜索形态） | `cn=lingtai-svc,ou=svc,dc=lingtai,dc=test` / `svcpass` |

健康检查：compose healthcheck 以「服务账号 bind + search 命中 alice」为就绪
判据（slapd 起来 + ldif 导入完成 + 认证/检索面就绪三合一；2.x 缺省 ACL
禁匿名读，探测必须带凭证）。

## 2.x 与 1.x 的三处不兼容（踩坑实录）

镜像 2.6.15（2026-11 最新稳定）相对网上文档主力 1.5.x：① env 全换名
（`LDAP_DOMAIN` 等被静默忽略，须 `OPENLDAP_BOOTSTRAP_*`）；② ldif 导入
路径变为 `/container/services/openldap-bootstrap/assets/ldif/data/custom/`；
③ 缺省监听 `ldap://:3890`（须 `OPENLDAP_URLS` 钉回 389）。另：缺省 ACL
禁匿名读。全部已在 docker-compose.yml 头注释与配置里固化。

## 用例接线

- 环境变量：`LINGTAI_TEST_LDAP_URL`（`scripts/test-all.sh` export 段缺省
  `ldap://127.0.0.1:1389`）；**未设或为空 → 真库用例 eprintln skip-warn
  后跳过（测试数不变，静默降级沿 PG/Neo4J 先例）**——全绿 ≠ LDAP 真跑了。
- 真库用例：`crates/lingtai-server/tests/ldap_real.rs`（直绑/搜索两形态 +
  错密码 + 死端口 + REST 401/503）；CLI e2e：`crates/lingtai-cli/tests/bin_e2e.rs`
  的 `ldap_login_container_e2e`（真 serve + 真 CLI login 全链）。
