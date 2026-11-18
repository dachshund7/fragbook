import { useLocation, useNavigate } from "react-router";

export default function useLocationState<T>(key: string, fallback: T) {
  const location = useLocation();
  const navigate = useNavigate();

  const state = (location.state?.[key] as T) ?? fallback;

  function setState(newState: T) {
    navigate(".", {
      state: { ...location.state, [key]: newState },
      replace: true,
      // A navigation to the same URL would otherwise run the route's loaders again: switching
      // tabs in the details view would load the whole game summary again
      defaultShouldRevalidate: false,
    });
  }

  return [state, setState] as const;
}
