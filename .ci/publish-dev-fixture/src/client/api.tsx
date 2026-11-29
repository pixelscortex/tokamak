import { createMemo } from "solid-js";
import { useClient, useQuery, view } from "@tokamaq/sdk/client";
import { useRouter } from "@tokamaq/runtime/router";
import { Button } from "@tokamaq/ui";
import { api } from "../server/_generated/api";

export const Home = view({ route: "/", title: "Smoke test" }, () => {
  const router = useRouter();
  const greeting = useQuery(useClient(), api.hello.read, () => ({}));
  const message = createMemo(() => greeting.data() ?? "Loading");
  return (
    <section class="flex p-8">
      <p role="status">{message()}</p>
      <Button onClick={() => router.navigate("/")}>Home</Button>
    </section>
  );
});
