import { useSettlement } from "../context";
import { Loading, Placeholder } from "../ui";

/** 管理 › 全部订单：对冲余额、转账记录与历史订单。 */
export function OrdersSection() {
  const { orders, balances, payments, ordersLoaded } = useSettlement();
  if (!ordersLoaded) return <Loading />;
  return (
    <Placeholder title="全部订单">
      {orders.length} 张订单 · {balances.length} 组对冲 · {payments.length}{" "}
      笔转账
    </Placeholder>
  );
}
