import type { DomainRole } from "../api/types";

/** 领域类型角色的展示短名（业务域文件原地展开行与 DDD 角色徽章共用）。 */
export function domainRoleLabel(role: DomainRole): string {
  switch (role) {
    case "port": return "PORT";
    case "adapter": return "ADAPTER";
    case "state_enum": return "STATE ENUM";
    case "alias": return "ALIAS";
    case "entity": return "ENTITY";
  }
}
