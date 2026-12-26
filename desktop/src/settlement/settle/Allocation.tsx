import type {
  Calculation,
  ExpenseCalculation,
  Share,
  UpstreamSummary,
} from "../types";
import { Placeholder } from "../ui";

/** 一个周期或一笔固定费用的分摊：标题、金额、计费依据与各人份额。 */
export function Allocation({
  value,
}: {
  value: Calculation | ExpenseCalculation;
  /** A newer preview is loading; the shown one is about to be replaced. */
  busy?: boolean;
}) {
  return (
    <Placeholder title="分摊明细">{value.allocations.length} 人</Placeholder>
  );
}

/** 各人份额的列表；有上游依据时带每人的上游明细。 */
export function AllocationRows({
  allocations,
}: {
  allocations?: Share[];
  upstream?: UpstreamSummary;
}) {
  return <Placeholder title="份额">{allocations?.length ?? 0} 人</Placeholder>;
}
