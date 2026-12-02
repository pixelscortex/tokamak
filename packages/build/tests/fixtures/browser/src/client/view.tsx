import { useQuery, useClient, view } from "@tokamaq/sdk/client";
import { createApi } from "@tokamaq/sdk";
import { createSignal } from "solid-js";
const api = createApi<{ fixture: { read: import("@tokamaq/sdk").FunctionReference<"query", {}, string> } }>();
export const dependency = () => import("plugin:other/client");
export const FixtureBody = (props: { label: string; text?: string }) => (
  <section>
    <h1>{props.label}</h1>
    <p>{props.text}</p>
  </section>
);
export const FixtureView = view({ route: "/fixture" }, () => {
  const [label] = createSignal("Fixture");
  const query = useQuery(useClient(), api.fixture.read, () => ({}));
  return <FixtureBody label={label()} text={query.data()} />;
});
