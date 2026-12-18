/**
 * 业务图视图共用的柔性护栏确认条。
 *
 * 与架构画布的展开护栏同款（见 archChrome.tsx 的 ArchGuardrailBanner）：
 * 全部是普通 `<button type="button">`，工作台里不允许出现浏览器原生确认对话框。
 * warn 档默认不出图，点「仍然渲染」后由视图在本组筛选参数内记住选择。
 */
interface Props {
  /** dataBudgetAssessment / contractBudgetAssessment 给出的 warn 档说明。 */
  message: string;
  onForce(): void;
}

export function BudgetConfirm({ message, onForce }: Props) {
  return (
    <div className="view-message budget-confirm" role="status">
      <span>{message}</span>
      <button type="button" onClick={onForce}>仍然渲染</button>
    </div>
  );
}
